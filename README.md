# reasoning-strip-proxy

A tiny OpenAI-compatible passthrough proxy that **removes `reasoning_content` /
`reasoning` fields** from responses (streaming and non-streaming), then forwards
everything else untouched.

```
OpenAI client ──(/v1/chat/completions)──▶ reasoning-strip-proxy ──▶ LLM server
                                          drops reasoning_content    (LM Studio, Ollama, ...)
```

## Why

Servers like **LM Studio** correctly separate a model's chain-of-thought into the
non-standard `reasoning_content` field (and `delta.reasoning_content` when streaming),
keeping `content` clean. But some OpenAI-compatible clients pick that field up and
**surface the reasoning in their visible output** — leaking the model's thinking into
chat messages, logs, etc.

Because `content` already contains no `<think>` tags in that case, `<think>`-tag
stripping does **not** help. Dropping the field is the reliable fix. This proxy does
exactly that and nothing else.

- Works for streaming (SSE) and non-streaming responses.
- Works across tool-call rounds.
- Leaves `[DONE]`, SSE event boundaries, `tool_calls`, and `content` untouched.
- Auth pass-through: the client's `Authorization` header is forwarded verbatim; the
  proxy holds no key of its own.

## Configuration

Environment variables:

| Variable       | Default                  | Description |
|----------------|--------------------------|-------------|
| `RSP_UPSTREAM` | `http://127.0.0.1:1234`  | Upstream OpenAI-compatible base URL. If the proxy runs on the same host as the LLM server, keep `localhost`. |
| `RSP_LISTEN`   | `0.0.0.0:1235`           | Listen address. `0.0.0.0` lets other machines on the LAN reach it. |

## Build

Requires a Rust toolchain (https://rustup.rs).

```bash
cargo build --release
# binary: target/release/reasoning-strip-proxy  (.exe on Windows)
```

The upstream is assumed to be plain HTTP, so there is **no TLS backend dependency**
(`reqwest` is built with `default-features = false`). This keeps Windows builds and
cross-compilation simple.

### Cross-compile to Windows from macOS/Linux

```bash
brew install mingw-w64          # or your distro's mingw-w64 package
rustup target add x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu
# binary: target/x86_64-pc-windows-gnu/release/reasoning-strip-proxy.exe
```

## Run

```bash
RSP_UPSTREAM=http://127.0.0.1:1234 RSP_LISTEN=0.0.0.0:1235 ./reasoning-strip-proxy
```

On Windows, run it at logon via Task Scheduler, or install it as a service (e.g. NSSM).
Startup order relative to the LLM server does not matter — connections are made per request.

### Point your client at the proxy

Set your client's OpenAI base URL to the proxy instead of the LLM server, e.g.
`http://<proxy-host>:1235/v1`. Some clients read the endpoint from a provider *key*
rather than a `base_url` field — check where your client actually gets the URL.

## Verify

```bash
# reasoning_content should be gone from the response:
curl -s http://127.0.0.1:1235/v1/chat/completions \
  -H "Authorization: Bearer $LLM_KEY" -H "Content-Type: application/json" \
  -d '{"model":"<your-model>","messages":[{"role":"user","content":"think then answer: 2+2?"}]}' \
  | python3 -c "import sys,json;m=json.load(sys.stdin)['choices'][0]['message'];print('reasoning_content present:', 'reasoning_content' in m)"
```

## Caveats

- **Empty content edge case**: if a model puts its whole answer inside the reasoning
  channel and emits no final `content`, dropping the field yields an empty message.
  In tool-call flows the final answer normally lands in `content` after the tool result,
  so this is rare. If it bites you, a future option could promote the tail of
  `reasoning_content` into `content` when `content` is empty (currently it is a plain drop).
- This proxy assumes the upstream **separates** reasoning into `reasoning_content`. If
  reasoning instead arrives inline as `<think>...</think>` inside `content`, dropping the
  field does nothing — you'd want tag-stripping for that case instead.

## Test

```bash
cargo test
```

Unit tests cover `scrub_json_body` and `scrub_sse_line` (field removal, `[DONE]` /
blank-line / non-JSON pass-through, and `tool_calls` preservation).

## License

MIT — see [LICENSE](LICENSE).
