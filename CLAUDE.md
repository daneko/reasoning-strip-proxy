# CLAUDE.md

このリポジトリで作業する Claude Code 向けガイド。

## このプロジェクトは何か

OpenAI 互換の薄い passthrough proxy（Rust 単一バイナリ）。上流の LLM サーバ（LM Studio /
Ollama 等）へ素通しし、レスポンスから `reasoning_content` / `reasoning` フィールドだけを削除する。

**動機**: LM Studio 等はモデルの思考を `reasoning_content`（stream は `delta.reasoning_content`）に
正しく分離し `content` をクリーンに保つ。ところが一部の OpenAI クライアントがその分離フィールドを
拾って可視出力に出してしまい、思考が漏れる。`content` には `<think>` タグも無いので**タグ除去では
止まらず、フィールド削除が確実**。本 proxy はそれだけを行う。

> 由来: ローカル LLM（LM Studio + gemma）を使う zeroclaw で思考漏れが起き、真因が「zeroclaw が
> reasoning_content を可視出力に出す」ことだと実測で特定 → フィールド削除 proxy で漏れ 3/3→0/3 を確認。
> 汎用ツールとして本リポジトリに切り出した。

## 構成

- `src/main.rs` — 全実装。
  - `proxy()`: 任意メソッド/パスを上流へ転送。レスポンスが `text/event-stream` なら行バッファして
    SSE を逐次スクラブ、それ以外は全文を読んでスクラブ。
  - `scrub_choices()` / `scrub_obj()`: `choices[].message` と `choices[].delta` から
    `STRIP_KEYS`（`reasoning_content`, `reasoning`）を削除。
  - `scrub_json_body()`（非stream）/ `scrub_sse_line()`（SSE 1行）。
- 設定は env のみ: `RSP_UPSTREAM`（既定 `http://127.0.0.1:1234`）, `RSP_LISTEN`（既定 `0.0.0.0:1235`）。

## 不変条件（壊さないこと）

- **削除するのは推論系キーだけ**。`content` / `tool_calls` / `role` / `usage` 等はそのまま。
- SSE の `[DONE]`・空行・イベント境界はそのまま通す。`data:` 以外の行・パース不能な payload は無改変で通す。
- 上流は **HTTP 前提（TLS バックエンド非依存）**。Windows ビルドを楽にするため `reqwest` は
  `default-features = false`。HTTPS 上流が必要になったら TLS feature 追加を明示的に判断する。
- 認証は素通し（クライアントの `Authorization` を転送）。proxy は鍵を持たない。

## コマンド

```bash
cargo test                 # ユニットテスト（scrub_* の検証）
cargo build --release      # リリースビルド
cargo clippy               # lint（CI を足すなら）
cargo fmt                  # 整形
# 手動起動
RSP_UPSTREAM=http://127.0.0.1:1234 RSP_LISTEN=0.0.0.0:1235 cargo run --release
```

Windows クロスビルド: `rustup target add x86_64-pc-windows-gnu` + mingw-w64 → `--target x86_64-pc-windows-gnu`。

## 変更時の注意

- ロジックを足すときは `scrub_*` のユニットテストを必ず追加。SSE はチャンク境界跨ぎがあるため、
  行バッファ（`'\n'` で分割し末尾の部分行を次チャンクへ持ち越し）の不変条件を崩さない。
- 「空 content フォールバック」（content 空かつ reasoning ありなら reasoning 末尾を content に繰り上げる）は
  README の Caveats 参照。入れる場合はオプトイン（env トグル）にして既定の単純削除挙動を変えないこと。
