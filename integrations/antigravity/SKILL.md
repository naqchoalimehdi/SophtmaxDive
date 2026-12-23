---
name: sophtmaxdive
description: Ultra-low-latency desktop automation & trainable Skill engine by sophtmax.com. Use to observe the screen via OS accessibility trees, execute desktop actions, teach new step-by-step Skills, or replay trained Skills at millisecond speed.
---

# SophtmaxDive Agent Skill

When the user asks to automate a desktop workflow or run a trained Skill:

1. **Check existing Skills first** with `dive_list_skills`. If a matching Skill exists, run it in one call with `dive_run_skill` (millisecond Tier-1 execution, zero vision-loop overhead).
2. **Preserve cross-app context** using `dive_memory` (`set` / `get`) whenever moving information from App A to App B so you never lose context when windows switch.
3. **Prefer semantic OS observation** (`dive_observe` with `include_screenshot: false` first) to read UIA elements before requesting screenshots.
4. **Compile repeated workflows into Skills** using `dive_train_start` → `dive_train_record_step` → `dive_train_finish` (or `dive_save_skill`) so future runs execute deterministically at native speed.
