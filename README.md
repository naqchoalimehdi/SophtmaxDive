# SophtmaxDive

**Ultra-low-latency Rust computer-use engine, trainable Skill runtime, and native desktop app by [sophtmax.com](https://sophtmax.com).**

Built to work both as a standalone desktop app and as a universal MCP server for **Antigravity**, **Claude Code**, **Codex**, **Hermes Agent**, and **Cursor**.

---

## Why SophtmaxDive?

Traditional vision-only computer-use agents send full screenshots to an LLM on every turn (2–4 s/turn) and forget context when switching between apps.

**SophtmaxDive** flips the paradigm with **Teach Once → Compile to Skill → 3-Tier Execution**:

| Tier | Mechanism | Typical Latency | LLM Cost |
|---|---|---:|---:|
| **Tier 1** | Native Rust OS APIs (Windows UI Automation, `SendInput`, `WM_CLOSE`, direct app/URL launch, clipboard, HTTP page fetch) | **5 – 50 ms/step** | **\$0** |
| **Tier 2** | Resolution-independent normalized coordinate fallback (Per-Monitor DPI Aware V2) | **10 – 40 ms/step** | **\$0** |
| **Tier 3** | Targeted text-only LLM transforms (e.g., summarization) with persistent cross-app working memory (`{{var}}`) | **0.5 – 2 s** | Minimal |

---

## Workspace Architecture

```text
SophtmaxDive/
├── crates/
│   ├── dive-core/       # Skill schema (.skill.json), working memory, safety gate, DPAPI-encrypted LLM client, starter skills
│   ├── dive-os/         # Native Windows OS backend (BitBlt capture, UIA tree, SendInput, WM_CLOSE, 3-tier runner)
│   ├── dive-trainer/    # Live click + keyboard + hotkey recorder & AI Skill Compiler
│   ├── dive-mcp/        # Native JSON-RPC 2.0 MCP server over stdio
│   └── dive-cli/        # Standalone `sophtmaxdive` CLI + MCP binary (~6.3 MB)
├── app/
│   ├── src-tauri/       # Native Tauri v2 desktop app backend (~13 MB)
│   └── ui/              # Clean zero-framework desktop UI
└── integrations/        # Ready-to-use configs for Antigravity, Claude Code, Codex, and Hermes Agent
```

---

## Quick Start (Windows)

### Prerequisites
- Rust toolchain (`rustc` / `cargo` 1.80+)
- Windows 10/11 (WebView2 is pre-installed on Windows 11)

### Build from Source

```powershell
git clone https://github.com/naqchoalimehdi/SophtmaxDive.git
cd SophtmaxDive
cargo build --release
```

This produces two standalone portable binaries in `target\release\`:
- `sophtmaxdive-app.exe` — Native Desktop App (Skills Library, Live Recorder, AI Skill Compiler, Inspector & Working Memory, Agent Connectors)
- `sophtmaxdive.exe` — CLI & MCP Server

### Run CLI & Starter Skills

```powershell
.\target\release\sophtmaxdive.exe doctor
.\target\release\sophtmaxdive.exe skill install-examples
.\target\release\sophtmaxdive.exe skill run desktop-speed-bench
```

---

## Connect to Any AI Agent (MCP)

Print ready-to-use configs for all supported agents:

```powershell
.\target\release\sophtmaxdive.exe connect all
```

- **Antigravity:** Add `sophtmaxdive mcp` to your MCP servers and install `integrations/antigravity/SKILL.md`.
- **Claude Code:** Copy `integrations/claude-code/mcp.json` into your project or Claude config.
- **Codex CLI:** `codex mcp add sophtmaxdive -- sophtmaxdive mcp`
- **Hermes Agent:** Merge `integrations/hermes/config.yaml` into `~/.hermes/config.yaml` and copy `integrations/hermes/SKILL.md` into `~/.hermes/skills/sophtmaxdive/`.

### MCP Tools Exposed
- `dive_observe` — Live foreground window, cursor, Windows UIA tree, and optional JPEG screenshot
- `dive_act` — Execute any single Tier-1/Tier-2/Tier-3 action directly
- `dive_list_skills` / `dive_run_skill` / `dive_save_skill` — List, replay, or compile Skills
- `dive_train_start` / `dive_train_record_step` / `dive_train_finish` — Step-by-step guided Skill training
- `dive_memory` — Persistent cross-app working memory (`list`, `get`, `set`, `clear`)

---

## Security & Privacy
- API keys are **never written in plaintext** to the repository or logs.
- Optional "Remember key securely" in the Desktop App encrypts keys using **Windows DPAPI** (`CryptProtectData`), bound to the current Windows user account.
- Press **Esc** at any time to abort live execution or stop recording.

---

## License
MIT © [Sophtmax](https://sophtmax.com)
