//! Pi's recorded estimates and offline, whole-request pricing fallbacks.
use super::{base_model, provider_from_model, Estimate, Pricer, UsageEvent};
use rust_decimal::Decimal;
use serde::Deserialize;
use std::{collections::BTreeMap, sync::LazyLock};

#[derive(Deserialize)]
struct Snapshot {
    version: String,
    rates: Vec<PiRate>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PiRate {
    provider: String,
    model: String,
    input: Decimal,
    output: Decimal,
    cache_read: Decimal,
    cache_write: Decimal,
}

struct Catalog {
    version: String,
    models: BTreeMap<String, Vec<PiRate>>,
}

static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    let snapshot: Snapshot = serde_json::from_str(include_str!("../../data/pi-pricing.json"))
        .expect("invalid embedded Pi pricing snapshot");
    let mut models = BTreeMap::<_, Vec<_>>::new();
    for rate in snapshot.rates {
        models.entry(key(&rate.model)).or_default().push(rate);
    }
    Catalog {
        version: snapshot.version,
        models,
    }
});

// Keep versions and variants intact. Gateways often add a vendor prefix and
// use dots where the vendor uses dashes (e.g. anthropic/claude-sonnet-4.5).
fn key(model: &str) -> String {
    base_model(model.rsplit('/').next().unwrap_or(model))
        .to_ascii_lowercase()
        .replace('.', "-")
}

fn vendor(model: &str) -> Option<&'static str> {
    if model.starts_with("gpt-")
        || model.starts_with("o3-")
        || model == "o3"
        || model.starts_with("o4-")
    {
        Some("openai")
    } else if model.starts_with("gemini-") {
        Some("google")
    } else {
        provider_from_model(model)
    }
}

impl PiRate {
    fn estimate(&self, event: &UsageEvent) -> Option<Estimate> {
        let u = &event.usage;
        let read = u.cached?;
        let write = u.cache_write?;
        let fresh = u.input.checked_sub(read)?.checked_sub(write)?;
        let cost = [
            (fresh, self.input),
            (u.output, self.output),
            (read, self.cache_read),
            (write, self.cache_write),
        ]
        .into_iter()
        .try_fold(Decimal::ZERO, |sum, (tokens, rate)| {
            sum.checked_add(Decimal::from(tokens).checked_mul(rate)?)
        })?
        .checked_div(Decimal::from(1_000_000))?;
        (cost > Decimal::ZERO).then(|| {
            priced(
                cost,
                format!("pi@{}:{}/{}", CATALOG.version, self.provider, self.model),
            )
        })
    }
}

fn priced(cost: Decimal, id: String) -> Estimate {
    Estimate {
        cost: Some(cost.normalize()),
        status: "priced".into(),
        assumptions: vec![],
        reason: None,
        rate_id: Some(id),
    }
}

impl Pricer {
    pub(super) fn estimate_pi(&self, event: &UsageEvent, configured: Option<&str>) -> Estimate {
        let provider = if event.provider == "unknown" {
            configured.unwrap_or(&event.provider)
        } else {
            &event.provider
        };
        let date = self
            .bundled
            .verified_for(provider)
            .unwrap_or_else(|| event.timestamp.date_naive());
        let price = |rate: &super::Rate| {
            let mut assumptions = vec!["Standard tier assumed: service tier not recorded".into()];
            if provider != event.provider {
                assumptions.push(format!("Configured pricing provider {provider} assumed"));
            }
            Self::price_rate(event, rate, assumptions)
        };
        if let Some(rate) = self.custom.as_ref().and_then(|table| {
            self.find_rate(
                table,
                &event.model,
                provider,
                "standard",
                date,
                event.usage.input,
            )
        }) {
            let estimate = price(rate);
            if estimate.cost.is_some() {
                return estimate;
            }
        }
        if let Some(recorded) = event
            .pi_cost
            .as_ref()
            .filter(|c| !c.from_provider && c.total > Decimal::ZERO)
        {
            return priced(recorded.total, "pi:recorded".into());
        }
        if let Some(rate) = self.find_rate(
            &self.bundled,
            &event.model,
            provider,
            "standard",
            date,
            event.usage.input,
        ) {
            let estimate = price(rate);
            if estimate.cost.is_some() {
                return estimate;
            }
        }

        let model = key(&event.model);
        let rates = CATALOG
            .models
            .get(&model)
            .map(Vec::as_slice)
            .unwrap_or_default();
        if let Some(estimate) = rates
            .iter()
            .find(|r| r.provider == event.provider && r.model == event.model)
            .and_then(|r| r.estimate(event))
        {
            return estimate;
        }

        // One vote per provider. Prefer curated prices to catalog aliases.
        let mut candidates = BTreeMap::new();
        for rate in &self.bundled.rates {
            let verified = self.bundled.verified_for(&rate.provider).unwrap_or(date);
            if rate.matches(
                &rate.model,
                &rate.provider,
                "standard",
                verified,
                event.usage.input,
            ) && key(&rate.model) == model
            {
                let estimate = price(rate);
                if estimate.cost.is_some_and(|c| c > Decimal::ZERO) {
                    candidates.insert(rate.provider.as_str(), estimate);
                }
            }
        }
        for rate in rates {
            if let Some(estimate) = rate.estimate(event) {
                candidates.entry(&rate.provider).or_insert(estimate);
            }
        }
        if candidates.is_empty() || matches!(model.as_str(), "" | "auto" | "unknown" | "default") {
            return Estimate::unpriced(
                format!("No usable Pi price for {}/{}", event.provider, event.model),
                vec![],
                None,
            );
        }
        let namespace = event.model.rsplit_once('/').map(|(prefix, _)| prefix);
        let mut estimate = if let Some(preferred) = candidates
            .remove(provider)
            .or_else(|| namespace.and_then(|v| candidates.remove(v)))
            .or_else(|| vendor(&model).and_then(|v| candidates.remove(v)))
        {
            preferred
        } else {
            median(candidates.into_values().collect())
        };
        estimate.status = "assumed".into();
        estimate.assumptions.push(format!(
            "Pi price inferred for {}/{} using {}",
            event.provider,
            event.model,
            estimate.rate_id.as_deref().unwrap_or_default()
        ));
        estimate
    }
}

fn median(mut estimates: Vec<Estimate>) -> Estimate {
    estimates.sort_by_key(|e| e.cost);
    let mid = estimates.len() / 2;
    if estimates.len() % 2 == 1 {
        return estimates.swap_remove(mid);
    }
    let (a, b) = (&estimates[mid - 1], &estimates[mid]);
    let low = a.cost.unwrap();
    let cost = low + (b.cost.unwrap() - low) / Decimal::TWO;
    priced(
        cost,
        format!(
            "median({},{})",
            a.rate_id.as_deref().unwrap(),
            b.rate_id.as_deref().unwrap()
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn median_uses_whole_request_costs() {
        let candidates = |values: &[u32]| {
            values
                .iter()
                .map(|&v| priced(v.into(), v.to_string()))
                .collect()
        };
        let odd = median(candidates(&[25, 8, 10]));
        assert_eq!(odd.cost, Some(Decimal::TEN));
        let even = median(candidates(&[25, 8, 10, 13]));
        assert_eq!(even.cost, Some(Decimal::new(115, 1)));
        assert_eq!(even.rate_id.as_deref(), Some("median(10,13)"));
    }
}
