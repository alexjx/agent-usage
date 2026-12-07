# Antigravity accounting fixtures

`desktop-2.19.1-gen-metadata.json` contains scrubbed `gen_metadata` rows captured by CodeBurn on Antigravity App 2.19.1. The fixture preserves usage counters and generation-to-step links. The integration test supplies synthetic step timestamps and checks token totals against the upstream fixture expectations. The original fixture is distributed under the included MIT license. [Pinned source](https://github.com/getagentseal/codeburn/blob/253c9fe85ac6b34e560aaa51c333ff0f4c56dff1/tests/fixtures/antigravity-standalone/gen-metadata.json), [Upstream accounting assertions](https://github.com/getagentseal/codeburn/blob/253c9fe85ac6b34e560aaa51c333ff0f4c56dff1/tests/providers/antigravity.test.ts).

The CLI and IDE paths exercised in `tests/antigravity.rs` contain synthetic data built with the observed wire layout. The fixture set certifies no standalone IDE version.
