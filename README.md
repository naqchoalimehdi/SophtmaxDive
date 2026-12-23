<div align="center">

# SophtmaxDive

**The open-source, ultra-low-latency Rust desktop automation engine & trainable Skill runtime — by [sophtmax.com](https://sophtmax.com).**

*A fast, robust, 100% open-source alternative to paid computer-use tools like Skydive, Operator, and cloud desktop agents — built for both everyday desktop users and AI agents (**Antigravity**, **Claude Code**, **Codex**, **Hermes Agent**, **Cursor**).*

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Built with Rust](https://img.shields.io/badge/Engine-Rust%20Native-orange.svg)](Cargo.toml)
[![Desktop UI: Tauri v2](https://img.shields.io/badge/Desktop%20App-Tauri%20v2-0ea5e9.svg)](app/src-tauri)
[![Protocol: MCP](https://img.shields.io/badge/Agent%20Protocol-MCP%20Native-10b981.svg)](crates/dive-mcp)

</div>

---

## Why SophtmaxDive?

Most paid computer-use tools (like Skydive and cloud vision agents) lock you into **monthly subscriptions, slow screenshot-per-turn vision loops (2–5 s per click), and brittle workflows** that forget context the moment they switch apps.

**SophtmaxDive** is engineered from the ground up in **Rust** to be **robust, deterministic, and blazingly fast** — with **zero vendor lock-in** and **bring-your-own-model** (OpenAI-compatible, DashScope/Qwen/DeepSeek, OpenRouter, or local Ollama).

### Teach Once → Compile to Skill → Execute in Milliseconds

Instead of paying an LLM to stare at screenshots on every single click, SophtmaxDive compiles workflows into reusable **Skills** and runs them on a **3-Tier Execution Engine**:

| Tier | How It Runs | Typical Latency | LLM Cost |
|---|---|---:|---:|
| **Tier 1 — Native OS & Semantic UIA** | Windows UI Automation (UIA), `SendInput`, `WM_CLOSE`, direct app/URL launch, clipboard, HTTP page extraction | **5 – 50 ms / step** | **\$0** |
| **Tier 2 — DPI-Aware Coordinates** | Per-Monitor DPI Aware V2 (`1:1` physical pixel) normalized coordinate fallback | **10 – 40 ms / step** | **\$0** |
| **Tier 3 — Targeted Cognitive LLM** | Text-only LLM calls **only** for reasoning/summarization, backed by persistent cross-app working memory (`{{var}}`) | **0.5 – 2 s** | **Minimal** |

---

## Real-World Performance Benchmark

Tested on Windows 11 (`1920×1200`, 125% DPI scaling) on the same multi-app task (*"Open Microsoft Edge, browse Dawn Newspaper, summarize the top 3 stories, and write them into Microsoft Word"*) using the same model (`deepseek-v4.1-flash`):

| Engine | Total Time | LLM Calls | Local OS Overhead | Outcome |
|---|---:|---:|---:|---|
| Traditional Python Vision Loop | 174.6 s (2m 55s) | 25 turns | ~300 ms/turn | Failed (`max_turns`, looped 3× across Edge ↔ Word) |
| **SophtmaxDive (Rust 3-Tier Skill)** | **6.21 s** | **1 call** | **1.48 s total (6 steps)** | **100% Succeeded (7/7 steps)** |

- **Binary footprint:** `sophtmaxdive.exe` (**6.3 MB**) + `sophtmaxdive-app.exe` (**13 MB**, Tauri v2 — no Electron, no Python runtime).
- **Offline Skills:** Pure Tier-1 Skills (like `desktop-speed-bench` and `quick-browse-search`) complete in **<1 second** with **zero API key** and **\$0 spend**.

---

## SophtmaxDive vs. Paid Computer-Use Tools

| Capability | SophtmaxDive (Open Source) | Paid Tools (Skydive & Cloud Agents) |
|---|---|---|
| **Pricing & License** | Free, MIT open source, self-hosted | Monthly subscription + per-step cloud markup |
| **Execution Engine** | Native Rust (Windows UIA + `SendInput` + DPAPI) | Cloud-routed vision loops / heavy Electron wrappers |
| **Latency per Action** | **5 – 50 ms** (Tier-1 native) | 2,000 – 5,000 ms (vision round-trip per action) |
| **Cross-App Memory** | Persistent `{{var}}` working memory across apps | Drops context when switching windows |
| **Teachable Skills** | Live Click + Keyboard Recorder & AI Skill Compiler | Re-plans from scratch every run |
| **Universal Agent Support** | Native MCP for Antigravity, Claude Code, Codex, Hermes, Cursor | Closed ecosystem |
| **Privacy & Keys** | Local execution, Windows DPAPI encrypted keys, zero telemetry | Screenshots & keys sent to vendor cloud |

---

## Key Features

- **Native Desktop App (`sophtmaxdive-app.exe`):** Clean, distraction-free Tauri v2 desktop UI with Skills Library, ad-hoc **Run Task** command bar, Live Desktop Recorder, AI Skill Compiler, UIA Inspector, Working Memory editor, and 1-click Agent MCP configs.
- **Full Live Recorder (Clicks + Typing + Hotkeys):** Minimizes out of the way, records clicks with **Windows UI Automation** semantic anchors (`Name`, `ControlType`, `AutomationId`, window title), buffered typed text, and hotkeys (`Ctrl+C`, `Ctrl+V`, `Enter`, etc.) until you press `Esc`.
- **AI Skill Compiler:** Describe any workflow in plain English (or refine a recorded session) to generate a fast, deterministic `.skill.json` with zero manual JSON editing.
- **Robust Popup & Focus Handling:** Auto-minimizes before live execution so target apps get true foreground focus, uses `PER_MONITOR_AWARE_V2` DPI scaling, paced keyboard chords, and native `WM_CLOSE` dismissal for modal popups (like Microsoft Office Activation Wizard).
- **Universal MCP Server (`sophtmaxdive mcp`):** Plug directly into **Antigravity**, **Claude Code**, **Codex**, **Hermes Agent**, and **Cursor** over stdio JSON-RPC 2.0.

---

## Quick Start (Windows)

### Prerequisites
- [Rust toolchain](https://rustup.rs/) (`rustc` / `cargo` 1.80+)
- Windows 10 or Windows 11 (WebView2 is built into Windows 11)

### Build Portable Release Binaries

```powershell
git clone https://github.com/naqchoalimehdi/SophtmaxDive.git
cd SophtmaxDive
cargo build --release
```

This builds two standalone, zero-install portable binaries in `target\release\`:
- **`sophtmaxdive-app.exe`** — Native Desktop App (double-click to launch)
- **`sophtmaxdive.exe`** — CLI & MCP Server

### Try It in 10 Seconds

```powershell
# 1. Verify capture speed, 1:1 DPI display, and UIA tree
.\target\release\sophtmaxdive.exe doctor

# 2. Install the 5 built-in starter Skills
.\target\release\sophtmaxdive.exe skill install-examples

# 3. Run an offline Tier-1 speed benchmark (<1s, no API key needed)
.\target\release\sophtmaxdive.exe skill run desktop-speed-bench
```

---

## Connect to Any AI Agent (MCP)

Print ready-to-paste configs for every supported agent:

```powershell
.\target\release\sophtmaxdive.exe connect all
```

| Agent | Integration |
|---|---|
| **Antigravity** | Add `sophtmaxdive mcp` to your MCP servers + install [`integrations/antigravity/SKILL.md`](integrations/antigravity/SKILL.md) |
| **Claude Code** | Copy [`integrations/claude-code/mcp.json`](integrations/claude-code/mcp.json) into `.mcp.json` |
| **Codex CLI** | Run `codex mcp add sophtmaxdive -- sophtmaxdive mcp` |
| **Hermes Agent** | Merge [`integrations/hermes/config.yaml`](integrations/hermes/config.yaml) into `~/.hermes/config.yaml` + copy [`integrations/hermes/SKILL.md`](integrations/hermes/SKILL.md) |

### Exposed MCP Tools
- `dive_observe` — Live foreground window, cursor, Windows UIA tree, and optional JPEG screenshot
- `dive_act` — Execute any Tier-1 / Tier-2 / Tier-3 action directly
- `dive_list_skills` / `dive_run_skill` / `dive_save_skill` — List, replay, or save compiled Skills
- `dive_train_start` / `dive_train_record_step` / `dive_train_finish` — Step-by-step guided Skill training
- `dive_memory` — Persistent cross-app working memory (`list`, `get`, `set`, `clear`)

---

## Workspace Architecture

```text
SophtmaxDive/
├── crates/
│   ├── dive-core/       # Skill schema (.skill.json), WorkingMemory, safety gate, DPAPI LLM client, starter skills
│   ├── dive-os/         # Windows native backend (BitBlt capture, UIA, SendInput, WM_CLOSE, 3-tier runner)
│   ├── dive-trainer/    # Live click + keyboard + hotkey recorder & AI Skill Compiler
│   ├── dive-mcp/        # Native JSON-RPC 2.0 MCP server over stdio
│   └── dive-cli/        # Standalone `sophtmaxdive` CLI & MCP binary
├── app/
│   ├── src-tauri/       # Tauri v2 desktop app backend
│   └── ui/              # Lightweight native-grade desktop UI
└── integrations/        # Ready-to-use configs for Antigravity, Claude Code, Codex, and Hermes Agent
```

---

## Security & Safety by Design

- **Zero plaintext keys:** API keys are never written to the repository or logs. Enabling *"Remember key securely"* encrypts credentials with **Windows DPAPI** (`CryptProtectData`), bound strictly to your Windows user profile.
- **Instant hardware kill-switch:** Press **`Esc`** at any time to abort live execution or stop recording.
- **Safety gate:** Destructive actions and risky hotkeys are checked before execution.

---

## Roadmap

- [x] Native Rust Windows engine (DPI-aware UIA, `SendInput`, `WM_CLOSE`, clipboard, 3-tier runner)
- [x] Live Click + Keyboard + Hotkey Recorder & AI Skill Compiler
- [x] Native MCP Server + Connectors for Antigravity, Claude Code, Codex, and Hermes Agent
- [x] Tauri v2 Desktop App with DPAPI encrypted key storage
- [ ] Direct Browser CDP/DOM bridge for complex web apps
- [ ] Local Tier-2 visual template matching & ONNX OCR fallback
- [ ] macOS (`ScreenCaptureKit` + `AXUIElement`) & Linux backends
- [ ] Signed Windows `.msi` and macOS `.dmg` releases

---

## Contributing & License

Contributions, issues, and Skill templates are welcome!

MIT License © 2026 **[Sophtmax](https://sophtmax.com)**
