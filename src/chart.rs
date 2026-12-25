//! Terminal charts for usage reports and the live monitor.
use crate::{
    model::AgentKind,
    render::{self, Style},
    report::{AgentActivity, MonitorInfo},
};
use std::time::Duration;
use unicode_width::UnicodeWidthStr;

pub fn token_totals<'a>(
    title: &str,
    points: impl Iterator<Item = (&'a str, u64)>,
    style: &Style,
    width: usize,
    ascii: bool,
) -> Vec<String> {
    let points: Vec<_> = points.collect();
    let peak = points.iter().map(|p| p.1).max().unwrap_or(0);
    if peak == 0 || width < 32 {
        return Vec::new();
    }
    // Leave the lowest subtotal visible above the truncated baseline.
    let minimum = points.iter().map(|p| p.1).min().unwrap();
    let baseline = minimum - minimum.div_ceil(10);
    let range = peak - baseline;
    let labels = [
        render::number(peak, false),
        String::new(),
        String::new(),
        if range > 1 {
            render::number(baseline + range / 2, false)
        } else {
            String::new()
        },
        String::new(),
        String::new(),
        render::number(baseline, false),
    ];
    let height = labels.len() - 1;
    let axis = labels.iter().map(String::len).max().unwrap();
    let plot = width - axis - 2;
    let label_width = points.iter().map(|p| p.0.len()).max().unwrap();
    let span = plot.saturating_sub(label_width);
    let last = points.len() - 1;
    let position = |index: usize| {
        label_width / 2
            + (index * span + last / 2)
                .checked_div(last)
                .unwrap_or(span / 2)
    };
    // Keep spikes when several periods land on the same terminal column.
    let mut columns = vec![None; plot];
    for (index, &(_, total)) in points.iter().enumerate() {
        let col = &mut columns[position(index)];
        *col = Some(total.max(col.unwrap_or(0)));
    }
    // Connect observed heights in screen space only. Each original point
    // stays on the outline, including sharp changes between adjacent dates.
    let mut heights = vec![0; plot];
    let mut previous = None;
    for (x, total) in columns.into_iter().enumerate() {
        let Some(total) = total else { continue };
        let scaled = (total - baseline) as u128 * height as u128 * 8;
        let units = ((scaled + range as u128 / 2) / range as u128) as usize;
        let units = units.max(usize::from(total > baseline));
        if let Some((start, left)) = previous {
            let distance = x - start;
            for (i, cell) in heights[start..x].iter_mut().enumerate() {
                *cell = (left * (distance - i) + units * i + distance / 2) / distance;
            }
        }
        heights[x] = units;
        previous = Some((x, units));
    }
    if last == 0 {
        let center = position(0);
        let units = heights[center];
        heights[center - 2..=center + 2].fill(units);
    }
    let mut lines = vec![style.paint("bold", title)];
    for (level, label) in labels[..height].iter().enumerate() {
        let bottom = (height - level - 1) * 8;
        let row: String = heights
            .iter()
            .map(|units| bar_glyph(units.saturating_sub(bottom).min(8), ascii))
            .collect();
        let tick = match (ascii, label.is_empty()) {
            (true, true) => '|',
            (true, false) => '+',
            (false, true) => '│',
            (false, false) => '┤',
        };
        lines.push(format!(
            "{}{}",
            style.paint("meta", format!("{label:>axis$} {tick}")),
            style.paint("accent", row.trim_end())
        ));
    }
    let (corner, rule) = if ascii { ('+', "-") } else { ('└', "─") };
    lines.push(style.paint(
        "meta",
        format!("{:>axis$} {corner}{}", labels[height], rule.repeat(plot)),
    ));
    let mut dates = String::new();
    let intervals = last.min(span / (label_width + 5)).min(6);
    for i in 0..=intervals {
        let index = (i * last + intervals / 2) / intervals.max(1);
        let date = points[index].0;
        let start = axis + 2 + position(index) - date.len() / 2;
        if index != last && start + date.len() + 1 + label_width > width {
            continue;
        }
        if start > dates.len() {
            dates.push_str(&" ".repeat(start - dates.len()));
            dates.push_str(date);
        }
    }
    lines.push(style.paint("meta", dates));
    lines
}

fn bar_glyph(fill: usize, ascii: bool) -> char {
    if ascii && fill > 0 {
        '#'
    } else {
        [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'][fill]
    }
}

fn rate_label(rate: f64) -> String {
    if rate >= 1_000_000_000_000.0 {
        format!("{rate:.1e}")
    } else if rate >= 10.0 {
        render::number(rate.round() as u64, false)
    } else if rate > 0.0 {
        format!("{rate:.1}")
    } else {
        "0".into()
    }
}

/// Spread historical/live points across the plot without inventing intermediate
/// values. Narrow charts retain the newest points rather than dropping spikes.
pub fn speed_history(
    info: &MonitorInfo,
    style: &Style,
    width: usize,
    rows: usize,
    ascii: bool,
) -> Vec<String> {
    history(
        &info.output_speed_history,
        ChartKind::Logged,
        style,
        width,
        rows,
        ascii,
    )
}

/// One agent's timing estimates, or logged throughput when no estimates are visible.
pub fn agent_history(
    activity: &AgentActivity,
    interval: Duration,
    style: &Style,
    width: usize,
    rows: usize,
    ascii: bool,
) -> Vec<String> {
    history(
        &activity.estimated_output_speed_history,
        ChartKind::Agent {
            agent: activity.agent,
            interval,
            fallback: &activity.fallback_output_speed_history,
        },
        style,
        width,
        rows,
        ascii,
    )
}

enum ChartKind<'a> {
    Logged,
    Agent {
        agent: AgentKind,
        interval: Duration,
        fallback: &'a [Option<f64>],
    },
}

fn history(
    history: &[Option<f64>],
    kind: ChartKind<'_>,
    style: &Style,
    width: usize,
    rows: usize,
    ascii: bool,
) -> Vec<String> {
    if width < 32 || rows < 2 {
        return Vec::new();
    }
    // Reserve enough room for abbreviated or scientific tick labels at every scale.
    let axis_width = 7;
    let plot_width = width.saturating_sub(axis_width + 2);
    let visible = |len: usize| len.saturating_sub(plot_width)..;
    let samples = &history[visible(history.len())];
    // Logged batches and timed responses measure different rates. Mixing them
    // lets the same batch change the scale as it moves between bins.
    let fallback = match kind {
        ChartKind::Agent { fallback, .. } if samples.iter().all(Option::is_none) => {
            &fallback[visible(fallback.len())]
        }
        _ => &[],
    };
    let uses_fallback = fallback.iter().any(Option::is_some);
    let samples = if uses_fallback { fallback } else { samples };
    let count = samples.len();
    let (peak, average, valid) = samples
        .iter()
        .flatten()
        .copied()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .fold((0.0_f64, 0.0_f64, 0usize), |(peak, mean, count), rate| {
            // Online mean avoids overflowing when large valid values are summed.
            (
                peak.max(rate),
                mean + (rate - mean) / (count + 1) as f64,
                count + 1,
            )
        });
    let agent_title;
    let (title, compact, minimum) = match kind {
        ChartKind::Logged => ("Logged output tok/s", "Log tok/s", "tok/s"),
        ChartKind::Agent { agent, .. } => {
            let source = if uses_fallback { "logged " } else { "" };
            agent_title = format!("{} {source}output tok/s", agent.display_name());
            let title = agent_title.as_str();
            (title, title, title)
        }
    };
    let per_agent = matches!(kind, ChartKind::Agent { .. });
    let separator = if ascii { " / " } else { " · " };
    let statistics = if valid == 0 {
        format!("avg n/a{separator}peak n/a")
    } else {
        format!(
            "avg {}{separator}peak {}",
            rate_label(average),
            rate_label(peak)
        )
    };
    let last = if per_agent { samples } else { history }
        .iter()
        .rev()
        .copied()
        .flatten()
        .find(|rate| rate.is_finite() && *rate > 0.0)
        .map(rate_label)
        .unwrap_or_else(|| "n/a".into());
    let latest = format!("last {last}");
    let full_statistics = format!("{statistics}{separator}{latest}");
    let heading = [
        (title, full_statistics.as_str()),
        (title, statistics.as_str()),
        (compact, full_statistics.as_str()),
        (compact, statistics.as_str()),
        (minimum, statistics.as_str()),
        (title, latest.as_str()),
        (compact, latest.as_str()),
    ]
    .into_iter()
    .find(|(label, stats)| label.width() + stats.width() < width)
    .map_or_else(
        || style.paint("meta", title),
        |(label, stats)| {
            format!(
                "{}{}{}",
                style.paint("meta", label),
                " ".repeat(width - label.width() - stats.width()),
                style.paint("accent", stats)
            )
        },
    );
    let scale = peak.max(1.0);
    let bar_rows = rows - 1;
    let mut lines = vec![heading];
    for row in 0..bar_rows {
        let rows_above_zero = bar_rows - row;
        let tick = rate_label(scale * (rows_above_zero as f64 / bar_rows as f64));
        let mut line = style.paint("meta", format!("{tick:>axis_width$}  "));
        for column in 0..plot_width {
            let index = column * count / plot_width;
            let Some(rate) = samples
                .get(index)
                .copied()
                .flatten()
                .filter(|v| v.is_finite() && *v > 0.0)
            else {
                line.push(' ');
                continue;
            };
            let units = ((rate / scale * bar_rows as f64 * 8.0).round() as usize).max(1);
            let fill = units.saturating_sub((rows_above_zero - 1) * 8).min(8);
            let glyph = bar_glyph(fill, ascii);
            let role = if index + 1 == count { "bold" } else { "accent" };
            line.push_str(&style.paint(role, glyph.to_string()));
        }
        if !per_agent && samples.is_empty() && row == rows / 2 {
            line = style.paint("meta", format!("{:>axis_width$}  Waiting for samples", ""));
        }
        lines.push(line);
    }
    // The upper-edge block meets the bottom of the bar glyphs in the preceding row.
    let baseline = if ascii { "-" } else { "▔" }.repeat(plot_width);
    lines.push(style.paint("meta", format!("{:>axis_width$}  {baseline}", 0)));
    let footer = match kind {
        ChartKind::Agent { interval, .. } => {
            elapsed_axis(interval * count as u32, plot_width, ascii)
        }
        ChartKind::Logged => {
            let left = if count == 1 {
                "1 point".into()
            } else {
                format!("{count} points")
            };
            let gap = plot_width.saturating_sub(left.width() + "latest".len());
            format!("{left}{}latest", " ".repeat(gap))
        }
    };
    lines.push(style.paint("meta", format!("{:>axis_width$}  {footer}", "")));
    lines
}

fn elapsed_axis(span: Duration, width: usize, ascii: bool) -> String {
    if span.is_zero() {
        return format!("{:>width$}", "now");
    }
    let left = elapsed_label(span, ascii);
    let middle = elapsed_label(span / 2, ascii);
    let middle_start = width.saturating_sub(middle.width()) / 2;
    let now_start = width.saturating_sub("now".len());
    let before_middle = middle_start.saturating_sub(left.width());
    let after_middle = now_start.saturating_sub(middle_start + middle.width());
    format!(
        "{left}{}{middle}{}now",
        " ".repeat(before_middle),
        " ".repeat(after_middle)
    )
}

fn elapsed_label(elapsed: Duration, ascii: bool) -> String {
    let minus = if ascii { '-' } else { '−' };
    let seconds = elapsed.as_secs();
    if seconds >= 3600 {
        format!("{minus}{}h{:02}m", seconds / 3600, seconds / 60 % 60)
    } else if seconds >= 60 {
        format!("{minus}{}m{:02}s", seconds / 60, seconds % 60)
    } else {
        let seconds = format!("{:.3}", elapsed.as_secs_f64());
        format!(
            "{minus}{}s",
            seconds.trim_end_matches('0').trim_end_matches('.')
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{cli::Cli, model::Scan, monitor::Tracker, report};
    use clap::Parser;

    #[test]
    fn trend_connects_the_peak_to_both_lower_endpoints() {
        let (_, style) = fixture(vec![]);
        let points = [("2026-01", 100), ("2026-02", 190), ("2026-03", 100)];
        let lines = token_totals(
            "Monthly total tokens",
            points.into_iter(),
            &style,
            65,
            false,
        );
        let outline: Vec<_> = lines[1..7]
            .iter()
            .map(|line| {
                line.chars()
                    .skip(5)
                    .collect::<String>()
                    .trim()
                    .chars()
                    .count()
            })
            .collect();
        assert_eq!(lines[1].matches('█').count(), 1);
        assert!(outline.windows(2).all(|pair| pair[0] < pair[1]));
        let base = lines[6].split_once('│').unwrap().1.trim();
        assert!(base.starts_with('▅') && base.ends_with('▅'));
        assert!(!base.contains(' '));
    }

    #[test]
    fn token_timeline_fits_and_preserves_peaks() {
        let (_, style) = fixture(vec![]);
        for ascii in [true, false] {
            let points = [
                ("2026-11-01", 100),
                ("2026-11-02", 145),
                ("2026-11-03", 190),
            ];
            let lines = token_totals("Daily total tokens", points.into_iter(), &style, 64, ascii);
            let full = if ascii { '#' } else { '█' };
            assert!(lines[1].trim_start().starts_with("190 "));
            assert!(lines[4].trim_start().starts_with("140 "));
            assert!(lines[7].trim_start().starts_with("90 "));
            let x = |row: usize, ch| lines[row].chars().position(|c| c == ch).unwrap();
            assert!(x(6, if ascii { '#' } else { '▅' }) < x(4, full));
            assert!(x(4, full) < x(1, full));
            let single = token_totals(
                "Weekly total tokens",
                [("2026-W44", 100)].into_iter(),
                &style,
                64,
                ascii,
            );
            assert!(single[7].trim_start().starts_with("90 "));
            assert!(single[1].contains(full));
            assert_eq!(
                lines[8].split_whitespace().collect::<Vec<_>>(),
                ["2026-11-01", "2026-11-02", "2026-11-03"]
            );
            for width in 32..100 {
                let dense = (0..500).map(|i| ("2026-11-01", if i == 100 { u64::MAX } else { 1 }));
                let lines = token_totals("Daily total tokens", dense, &style, width, ascii);
                assert!(lines.iter().all(|line| line.width() <= width));
                assert!(lines[1].contains(full));
            }
            assert!(
                token_totals("Daily total tokens", points.into_iter(), &style, 18, ascii)
                    .is_empty()
            );
            assert!(token_totals(
                "Daily total tokens",
                [("2026-11-01", 0)].into_iter(),
                &style,
                80,
                ascii
            )
            .is_empty());
        }
    }

    fn fixture(history: Vec<Option<f64>>) -> (MonitorInfo, Style) {
        let cli = Cli::parse_from(["agent-usage", "monitor", "--no-cost", "--color", "never"]);
        let report = report::build(
            &cli,
            chrono_tz::UTC,
            &Scan::default(),
            None,
            chrono::Utc::now(),
        )
        .unwrap();
        let mut info = Tracker::new(&Scan::default(), &report, false).info(0);
        info.output_speed_history = history;
        (info, Style::new(&cli, false))
    }

    #[test]
    fn bars_show_order_scale_zero_and_missing_data_without_fabricating_history() {
        let (info, style) = fixture(vec![Some(0.0), Some(5.0), Some(10.0), None]);
        let lines = speed_history(&info, &style, 33, 4, false);
        assert_eq!(lines.len(), 6);
        assert!(lines[0].contains("avg 5.0") && lines[0].contains("peak 10"));
        assert_eq!(&lines[3][9..], "      ████████████      ");
        assert_eq!(&lines[4][9..], "▔".repeat(24));
        assert!(lines[5].contains("4 points") && lines[5].ends_with("latest"));
        let (empty, style) = fixture(Vec::new());
        let output = speed_history(&empty, &style, 60, 4, false).join("\n");
        assert!(output.starts_with("Logged output tok/s"), "{output}");
        assert!(output.contains("Waiting for samples") && output.contains("0 points"));
        assert!(output.contains("avg n/a") && output.contains("peak n/a"));
        assert!(!output.contains('█'));
        assert!(output.contains("peak n/a · last n/a"));
        let (info, style) = fixture(vec![Some(10.0), Some(2.0), Some(0.0), Some(0.0)]);
        let heading = &speed_history(&info, &style, 80, 4, false)[0];
        assert!(heading.contains("peak 10 · last 2.0"), "{heading}");
        let (info, style) = fixture(vec![Some(10.0), None]);
        let heading = &speed_history(&info, &style, 80, 4, false)[0];
        assert!(heading.contains("peak 10 · last 10"), "{heading}");
    }

    #[test]
    fn narrow_charts_keep_recent_samples_and_fit_all_scales_and_ascii_modes() {
        let (mut info, style) = fixture(vec![Some(1000.0); 60]);
        info.output_speed_history[59] = Some(1.0);
        for width in [32, 40, 80, 140, 260] {
            for rows in [2, 4, 8] {
                for ascii in [false, true] {
                    let lines = speed_history(&info, &style, width, rows, ascii);
                    assert!(lines.iter().all(|line| line.width() <= width), "{lines:?}");
                    assert!(lines[0].contains("tok/s"));
                    assert_eq!(lines[1].chars().nth(9), Some(if ascii { '#' } else { '█' }));
                    assert_eq!(lines[rows].width(), width, "history must fill the plot");
                    if ascii {
                        assert!(lines.iter().all(|line| line.is_ascii()));
                    }
                }
            }
        }
        assert!(speed_history(&info, &style, 31, 4, false).is_empty());
        assert!(speed_history(&info, &style, 80, 1, false).is_empty());
        assert!(speed_history(&info, &style, 32, 4, false)
            .last()
            .unwrap()
            .contains("23 points"));
        assert!(speed_history(&info, &style, 32, 4, false)[0].contains("avg 957"));
        assert!(speed_history(&info, &style, 140, 4, false)[0].contains("avg 983"));
    }

    #[test]
    fn invalid_values_are_gaps_and_tiny_positive_rates_remain_visible() {
        let (info, style) = fixture(vec![
            Some(f64::NAN),
            Some(-1.0),
            Some(f64::MIN_POSITIVE),
            Some(f64::MAX),
        ]);
        let lines = speed_history(&info, &style, 33, 4, false);
        assert!(lines.iter().all(|line| line.width() <= 60));
        assert_eq!(&lines[3][9..], "            ▁▁▁▁▁▁██████");
        assert_eq!(&lines[4][9..], "▔".repeat(24));
        assert!(!lines.join("\n").contains("NaN"));
        assert!(lines[0].contains("avg 9.0e307"), "{lines:?}");
        let (large, style) = fixture(vec![Some(f64::MAX); 60]);
        let heading = speed_history(&large, &style, 32, 4, false).remove(0);
        assert!(
            heading.contains("avg 1.8e308") && !heading.contains("inf"),
            "{heading}"
        );
    }

    #[test]
    fn agent_charts_use_logged_rates_only_without_visible_timed_rates() {
        let (_, style) = fixture(Vec::new());
        for (agent, title) in [
            (AgentKind::Codex, "Codex output tok/s"),
            (AgentKind::ClaudeCode, "Claude output tok/s"),
            (AgentKind::Antigravity, "Antigravity output tok/s"),
            (AgentKind::Pi, "Pi output tok/s"),
        ] {
            let mut activity = AgentActivity {
                agent,
                last_message_speed: None,
                window_cost_usd: None,
                cost_partial: false,
                average_session_output_tokens_per_second: 0.0,
                since_ready_tokens: 0,
                window_tokens: 0,
                window_output_tokens: 0,
                output_tokens_per_second: 1000.0,
                output_speed_history: vec![Some(1000.0); 4],
                output_speed_window_seconds: 2,
                estimated_output_speed_history: vec![Some(20.0), None, None, Some(40.0)],
                fallback_output_speed_history: vec![Some(120.0), None, Some(24.0), Some(900.0)],
                logged_output_tokens_history: vec![12, 0, 50, 120],
            };
            for ascii in [false, true] {
                let interval = Duration::from_millis(1500);
                let lines = agent_history(&activity, interval, &style, 80, 4, ascii);
                assert!(lines[0].starts_with(title), "{lines:?}");
                assert!(lines[0].contains("avg 30") && lines[0].contains("peak 40"));
                let baseline = if ascii { "-" } else { "▔" };
                assert!(lines[1..4]
                    .iter()
                    .all(|row| { row.chars().skip(27).take(36).all(|cell| cell == ' ') }));
                assert!(lines[3].ends_with(if ascii { '#' } else { '█' }));
                assert_eq!(&lines[4][9..], baseline.repeat(71));
                let minus = if ascii { '-' } else { '−' };
                let axis = lines.last().unwrap();
                assert!(axis.starts_with(&format!("         {minus}6s")), "{axis:?}");
                assert!(axis.contains(&format!("{minus}3s")), "{axis:?}");
                assert!(axis.ends_with("now"));
                assert_eq!(axis.width(), 80);

                let narrow = agent_history(&activity, interval, &style, 32, 2, ascii);
                assert!(narrow[0].starts_with(title), "{narrow:?}");
                assert!(narrow.iter().all(|line| line.width() <= 32));
                assert!(narrow[1].ends_with(if ascii { '#' } else { '█' }));
                assert_eq!(&narrow[2][9..], baseline.repeat(23));
            }

            activity.estimated_output_speed_history = vec![None; 180];
            activity.fallback_output_speed_history = vec![None; 180];
            activity.logged_output_tokens_history = vec![0; 180];
            let interval = Duration::from_secs(2);
            let empty = agent_history(&activity, interval, &style, 80, 4, false);
            assert_eq!(empty.len(), 6);
            assert!(empty[0].starts_with(title) && empty[0].contains("peak n/a"));
            assert!(empty[1..4]
                .iter()
                .all(|row| { row.width() == 80 && row.chars().skip(9).all(|cell| cell == ' ') }));
            assert_eq!(&empty[4][9..], "▔".repeat(71));
            activity.logged_output_tokens_history[0] = 100;
            activity.logged_output_tokens_history[179] = 50;
            activity.estimated_output_speed_history[0] = Some(200.0);
            activity.fallback_output_speed_history[0] = Some(100.0);
            activity.fallback_output_speed_history[179] = Some(5.0);
            let untimed = agent_history(&activity, interval, &style, 80, 4, false);
            let agent_name = title.trim_end_matches(" output tok/s");
            assert!(untimed[0].starts_with(&format!("{agent_name} logged output tok/s")));
            assert!(untimed[0].contains("avg 5.0") && untimed[0].contains("peak 5.0"));
            assert!(untimed[3].ends_with('█'));
            assert_eq!(untimed[4..], empty[4..]);
            activity.estimated_output_speed_history[179] = Some(40.0);
            let wide = agent_history(&activity, interval, &style, 80, 4, false);
            assert!(wide[0].contains("avg 40") && wide[0].contains("peak 40"));
            assert!(wide[3].ends_with('█'));
            assert_eq!(wide[4], empty[4]);
            let axis = wide.last().unwrap();
            assert_eq!(empty.last(), Some(axis));
            assert!(
                axis.contains("−2m22s") && axis.contains("−1m11s"),
                "{axis:?}"
            );

            activity.estimated_output_speed_history.clear();
            activity.fallback_output_speed_history.clear();
            activity.logged_output_tokens_history.clear();
            let startup = agent_history(&activity, interval, &style, 32, 4, true);
            assert_eq!(startup.len(), 6);
            assert!(startup[1..4]
                .iter()
                .all(|row| { row.width() == 32 && row.chars().skip(9).all(|cell| cell == ' ') }));
            assert_eq!(&startup[4][9..], "-".repeat(23));
            assert_eq!(startup[5].trim_start(), "now");
        }
    }
}
