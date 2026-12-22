# chibi-runtime の取り込み

https://github.com/simulacra-inc/chibi-runtime の `bb96ae2`（2026-12-21、Apache-2.0）から `crates/core`・`crates/tts`・`crates/yomi` を取り込んだもの。

変えたところ:

- ブラウザ用の `web.rs` と `wasm-bindgen` を外した
- `core` の `memory.rs`（グローバルアロケータを置き換えるので Tsubu の mimalloc とぶつかる）と、確認用の `npy.rs` を外した
- `Cargo.toml` を書き直した

ほかのソースは元のまま。`js/frontend.js` の処理は `crates/speech/src/frontend.rs` に移植してある。
