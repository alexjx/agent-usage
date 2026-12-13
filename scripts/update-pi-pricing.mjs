// Run manually with Node.js, npm and tar. Only the resulting JSON ships in the binary.
// Source: @earendil-works/pi-ai by Mario Zechner (MIT)
// https://github.com/earendil-works/pi-mono/tree/main/packages/ai
// When updating, pin both the release and its npm dist.integrity SHA-512 digest.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { fileURLToPath, pathToFileURL } from "node:url";

const version = "0.74.2";
const digest = "ukQBHGDm20k9ZUS2cGjNN9vDJp/48r35xmvgSx3paCaC06r2N/PLuRZoJmwQ1ZM7f8T3072odv9YPWn+77w0LA==";
const url = `https://registry.npmjs.org/@earendil-works/pi-ai/-/pi-ai-${version}.tgz`;
const scratch = fileURLToPath(new URL("../.agents/tasks/", import.meta.url));
mkdirSync(scratch, { recursive: true });
const cwd = mkdtempSync(scratch + "pi-pricing-");

async function loadModels() {
    const archive = execFileSync("npm", [
        "pack", "--silent", "--ignore-scripts", "--prefer-offline", url,
    ], { cwd, encoding: "utf8" }).trim();
    const bytes = readFileSync(`${cwd}/${archive}`);
    assert.equal(createHash("sha512").update(bytes).digest("base64"), digest);
    const source = execFileSync("tar", ["-xOf", archive, "package/dist/models.generated.js"], {
        cwd, maxBuffer: 16 * 1024 * 1024,
    });
    const modulePath = `${cwd}/models.mjs`;
    writeFileSync(modulePath, source);
    return (await import(pathToFileURL(modulePath))).MODELS;
}

try {
    const models = await loadModels();
    const rates = [];
    for (const provider of Object.keys(models).sort()) {
        for (const model of Object.keys(models[provider]).sort()) {
            const { input, output, cacheRead, cacheWrite } = models[provider][model].cost;
            // Auto Router's negative sentinel has no fixed per-token price.
            if (provider === "openrouter" && model === "openrouter/auto" && input < 0) continue;
            for (const amount of [input, output, cacheRead, cacheWrite]) {
                assert(Number.isFinite(amount) && amount >= 0, `Invalid rate for ${provider}/${model}`);
            }
            // Pi lists USD per million tokens. Preserve explicit zero rates.
            rates.push({
                provider, model,
                input: String(input), output: String(output),
                cacheRead: String(cacheRead), cacheWrite: String(cacheWrite),
            });
        }
    }
    assert(rates.length > 0);
    const output = new URL("../data/pi-pricing.json", import.meta.url);
    writeFileSync(output, JSON.stringify({ version, rates }, null, 2) + "\n");
    console.log(`Wrote ${rates.length} rates from @earendil-works/pi-ai@${version}`);
} finally {
    rmSync(cwd, { recursive: true, force: true });
}
