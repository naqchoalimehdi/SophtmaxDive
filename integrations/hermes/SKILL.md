---
name: sophtmaxdive
description: Ultra-low-latency Rust desktop automation & trainable Skill runtime by sophtmax.com for Hermes Agent.
---

# SophtmaxDive for Hermes Agent

Use the `sophtmaxdive` MCP tools (or CLI `sophtmaxdive ... --json`) to control the desktop reliably at millisecond speed:

1. Call `dive_list_skills` first and prefer `dive_run_skill` when a trained Skill exists.
2. Call `dive_observe` (with `include_screenshot: false` first) to read live UI Automation elements before taking screenshots.
3. Store intermediate data in `dive_memory` (`set` / `get`) when moving information between apps so context is preserved across window switches.
4. Teach repeatable workflows once using `dive_train_start` → `dive_train_record_step` → `dive_train_finish` (or `dive_save_skill`).
