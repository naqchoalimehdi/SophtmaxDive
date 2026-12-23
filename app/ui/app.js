const invoke = window.__TAURI__.core.invoke;

const ICON_PLAY = `<svg class="ic-sm" viewBox="0 0 24 24" fill="currentColor"><polygon points="6 4 20 12 6 20 6 4"/></svg>`;

// Tab navigation
document.querySelectorAll('.nav-btn').forEach((btn) => {
  btn.addEventListener('click', () => {
    document.querySelectorAll('.nav-btn').forEach((b) => b.classList.remove('active'));
    document.querySelectorAll('.panel').forEach((p) => p.classList.remove('active'));
    btn.classList.add('active');
    document.getElementById(`tab-${btn.dataset.tab}`).classList.add('active');
  });
});

// Only one live run, recording or compile at a time: two would fight over mouse and keyboard.
let busy = false;
const BUSY_SELECTOR =
  '#btnQuickDo, #btnStartRecord, #btnAiGenerateSkill, #btnObserve, [data-run], [data-dry]';

function syncBusyButtons() {
  document.querySelectorAll(BUSY_SELECTOR).forEach((b) => (b.disabled = busy));
}

async function exclusive(fn) {
  if (busy) return;
  busy = true;
  syncBusyButtons();
  try {
    await fn();
  } finally {
    busy = false;
    syncBusyButtons();
  }
}

async function refreshStatus() {
  try {
    const st = await invoke('get_status');
    document.getElementById('stVersion').textContent = `v${st.version}`;
    document.getElementById('stDisplay').textContent = st.display;
    document.getElementById('stCapture').textContent = `${st.capture_ms} ms`;
    document.getElementById('stUia').textContent = `${st.uia_elements} (${st.uia_ms} ms)`;
    document.getElementById('stLlm').textContent = st.llm_configured ? st.llm_model : 'Offline (Tier 1/2)';
    document.getElementById('llmUrl').value = st.llm_base_url;
    document.getElementById('llmModel').value = st.llm_model;
    document.getElementById('llmMaxTokens').value = st.llm_max_tokens;
    document.getElementById('stDot').className = 'dot ok';
    document.getElementById('statusCard').title = '';
  } catch (err) {
    document.getElementById('stDot').className = 'dot err';
    document.getElementById('statusCard').title = String(err);
    console.error(err);
  }
}

async function loadSkills() {
  const grid = document.getElementById('skillsGrid');
  grid.innerHTML = '<div class="muted">Loading skills...</div>';
  try {
    const skills = await invoke('list_skills');
    if (!skills.length) {
      grid.innerHTML = `<div class="card"><p class="muted">No skills installed. Click <strong>Install Defaults</strong> or open <strong>Teach a Skill</strong>.</p></div>`;
      return;
    }
    grid.innerHTML = '';
    for (const s of skills) {
      const tagsHtml = (s.tags || [])
        .map((t) => `<span class="tag">${escapeHtml(t)}</span>`)
        .join('');
      const card = document.createElement('div');
      card.className = 'skill-card';
      card.innerHTML = `
        <div style="display:flex;flex-direction:column;gap:8px;">
          <div class="skill-card-head">
            <h3>${escapeHtml(s.name)}</h3>
            <span class="badge">${s.steps.length} steps</span>
          </div>
          <p class="muted">${escapeHtml(s.description || 'No description')}</p>
          ${tagsHtml ? `<div class="skill-tags">${tagsHtml}</div>` : ''}
        </div>
        <div class="actions">
          <button class="btn btn-primary btn-sm" data-run="${escapeAttr(s.name)}">${ICON_PLAY}<span>Run</span></button>
          <button class="btn btn-secondary btn-sm" data-dry="${escapeAttr(s.name)}">Dry Run</button>
          <button class="btn btn-ghost btn-sm" data-edit="${escapeAttr(s.name)}">JSON</button>
          <button class="btn btn-danger btn-sm" data-del="${escapeAttr(s.name)}">Delete</button>
        </div>
      `;
      card.querySelector('[data-run]').addEventListener('click', () => triggerSkill(s.name, false));
      card.querySelector('[data-dry]').addEventListener('click', () => triggerSkill(s.name, true));
      card.querySelector('[data-edit]').addEventListener('click', () => {
        document.getElementById('skillJsonEditor').value = JSON.stringify(s, null, 2);
        document.querySelector('[data-tab="teach"]').click();
      });
      card.querySelector('[data-del]').addEventListener('click', async () => {
        if (!confirm(`Delete skill '${s.name}'? This cannot be undone.`)) return;
        try {
          await invoke('delete_skill', { name: s.name });
        } catch (err) {
          alert(`Failed to delete skill: ${err}`);
        }
        loadSkills();
        refreshStatus();
      });
      grid.appendChild(card);
    }
    syncBusyButtons();
  } catch (err) {
    grid.innerHTML = `<div class="card"><p style="color:#f87171">${escapeHtml(String(err))}</p></div>`;
  }
}

function renderReport(report) {
  const card = document.getElementById('runReportCard');
  const title = document.getElementById('runReportTitle');
  const badge = document.getElementById('runReportBadge');
  const stepsEl = document.getElementById('runReportSteps');
  card.style.display = 'flex';
  title.textContent = `${report.skill_name} — ${report.total_elapsed_ms} ms`;
  badge.className = `badge ${report.ok ? 'ok' : 'err'}`;
  badge.textContent = report.ok ? 'PASSED' : 'FAILED';
  stepsEl.innerHTML = '';
  for (const st of report.steps) {
    const row = document.createElement('div');
    row.className = 'step-row';
    row.innerHTML = `
      <span class="badge ${st.ok ? 'ok' : 'err'}">${st.ok ? 'OK' : 'FAIL'}</span>
      <span class="mono muted">${escapeHtml(st.tier)}</span>
      <strong class="mono">${st.elapsed_ms} ms</strong>
      <span>${escapeHtml(st.title)} <span class="muted">${escapeHtml(st.detail || '')}</span></span>
    `;
    stepsEl.appendChild(row);
  }
  if (report.error) {
    const errDiv = document.createElement('div');
    errDiv.style.color = '#f87171';
    errDiv.style.fontSize = '12.5px';
    errDiv.textContent = `Error: ${report.error}`;
    stepsEl.appendChild(errDiv);
  }
}

function showRunning(label) {
  document.getElementById('runReportCard').style.display = 'flex';
  document.getElementById('runReportTitle').textContent = label;
  const badge = document.getElementById('runReportBadge');
  badge.className = 'badge';
  badge.textContent = 'RUNNING';
  document.getElementById('runReportSteps').innerHTML = '';
}

function showRunError(err) {
  const badge = document.getElementById('runReportBadge');
  badge.className = 'badge err';
  badge.textContent = 'ERROR';
  document.getElementById('runReportSteps').innerHTML =
    `<div style="color:#f87171">${escapeHtml(String(err))}</div>`;
}

function triggerSkill(name, dryRun) {
  return exclusive(async () => {
    const run = async (allowRisky) => {
      showRunning(`Running '${name}'${dryRun ? ' (dry-run)' : ''}...`);
      const report = await invoke('run_skill', { name, dryRun, allowRisky, vars: null });
      renderReport(report);
      return report;
    };
    try {
      const report = await run(false);
      // Blocked on the only reported step means the pre-run check stopped it: nothing has run yet.
      const blocked = report.steps.length === 1 && report.steps[0].tier === 'safety-gate';
      if (!dryRun && blocked && report.error.includes('allow_risky')) {
        const ok = confirm(
          `'${name}' was stopped before it started:\n\n${report.steps[0].title}\n${report.error}\n\nRun it anyway?`
        );
        if (ok) await run(true);
      }
      loadMemory();
    } catch (err) {
      showRunError(err);
    }
  });
}

async function loadMemory() {
  const list = document.getElementById('memoryList');
  const values = await invoke('memory_list');
  const entries = Object.entries(values || {});
  if (!entries.length) {
    list.innerHTML = '<div class="muted">No stored variables.</div>';
    return;
  }
  list.innerHTML = entries
    .map(
      ([k, v]) =>
        `<div class="mem-item"><strong>{{${escapeHtml(k)}}}</strong><div class="muted">${escapeHtml(
          v.length > 220 ? v.slice(0, 220) + '...' : v
        )}</div></div>`
    )
    .join('');
}

async function loadAgents() {
  const cfg = await invoke('get_agent_configs');
  const items = [
    { name: 'Antigravity', sub: 'MCP Config JSON', code: cfg.antigravity },
    { name: 'Claude Code', sub: '.mcp.json', code: cfg.claude_code },
    { name: 'Codex CLI', sub: 'Shell registration', code: cfg.codex },
    { name: 'Hermes Agent', sub: '~/.hermes/config.yaml', code: cfg.hermes },
  ];
  const grid = document.getElementById('agentsGrid');
  grid.innerHTML = '';
  for (const item of items) {
    const card = document.createElement('div');
    card.className = 'card';
    card.innerHTML = `
      <div class="card-header">
        <div>
          <h3>${item.name}</h3>
          <span class="muted">${item.sub}</span>
        </div>
        <button class="btn btn-secondary btn-sm">Copy</button>
      </div>
      <pre class="log-box">${escapeHtml(item.code)}</pre>
    `;
    card.querySelector('button').addEventListener('click', (e) => {
      const btn = e.currentTarget;
      navigator.clipboard.writeText(item.code).then(
        () => (btn.textContent = 'Copied'),
        () => (btn.textContent = 'Copy failed')
      );
      setTimeout(() => (btn.textContent = 'Copy'), 1500);
    });
    grid.appendChild(card);
  }
}

function quickDo() {
  const goal = document.getElementById('quickGoalInput').value.trim();
  const status = document.getElementById('quickDoStatus');
  if (!goal) return;
  exclusive(async () => {
    status.textContent = 'Compiling and executing task...';
    showRunning(`Running: ${goal}`);
    try {
      const report = await invoke('quick_do_task', { goal });
      status.textContent = report.ok
        ? `Completed in ${report.total_elapsed_ms} ms (saved as 'quick-task').`
        : `Stopped: ${report.error} (saved as 'quick-task').`;
      renderReport(report);
    } catch (err) {
      status.textContent = `Error: ${err}`;
      showRunError(err);
    }
    loadSkills();
    loadMemory();
  });
}
document.getElementById('btnQuickDo').addEventListener('click', quickDo);
document.getElementById('quickGoalInput').addEventListener('keydown', (e) => {
  if (e.key === 'Enter' && !e.isComposing) quickDo();
});

document.getElementById('btnRefreshStatus').addEventListener('click', refreshStatus);
document.getElementById('btnReloadSkills').addEventListener('click', loadSkills);
document.getElementById('btnInstallExamples').addEventListener('click', async () => {
  try {
    document.getElementById('quickDoStatus').textContent = await invoke('install_example_skills');
  } catch (err) {
    alert(`Failed to install skills: ${err}`);
  }
  await loadSkills();
  await refreshStatus();
});

document.getElementById('btnAiGenerateSkill').addEventListener('click', () => exclusive(async () => {
  const name = document.getElementById('aiSkillName').value.trim() || 'ai-skill';
  const goal = document.getElementById('aiSkillGoal').value.trim();
  const status = document.getElementById('aiGenStatus');
  if (!goal) {
    status.textContent = 'Enter a workflow description first.';
    return;
  }
  status.textContent = 'Compiling skill...';
  try {
    const skill = await invoke('generate_skill_ai', { name, goal });
    status.textContent = `Saved '${skill.name}' (${skill.steps.length} steps).`;
    document.getElementById('skillJsonEditor').value = JSON.stringify(skill, null, 2);
    await loadSkills();
    await refreshStatus();
  } catch (err) {
    status.textContent = `Error: ${err}`;
  }
}));

document.getElementById('btnStartRecord').addEventListener('click', () => exclusive(async () => {
  const name = document.getElementById('trainName').value.trim() || 'recorded-skill';
  const description = document.getElementById('trainDesc').value.trim() || 'Recorded desktop workflow';
  const enhanceWithAi = document.getElementById('chkEnhanceAi').checked;
  const log = document.getElementById('trainLog');
  log.style.display = 'block';
  log.textContent = `Recording '${name}' (clicks, typing, hotkeys)... Press Esc when done.`;
  try {
    const skill = await invoke('record_skill_clicks', {
      name,
      description,
      maxSeconds: 90,
      enhanceWithAi,
    });
    log.textContent = `Compiled '${skill.name}' (${skill.steps.length} steps)\n\n` + JSON.stringify(skill, null, 2);
    await loadSkills();
    await refreshStatus();
  } catch (err) {
    log.textContent = `Error: ${err}`;
    loadSkills(); // the plain recording may have been saved even so
  }
}));

document.getElementById('btnSaveJsonSkill').addEventListener('click', async () => {
  try {
    const skill = JSON.parse(document.getElementById('skillJsonEditor').value);
    const path = await invoke('save_skill', { skill });
    alert(`Saved skill to ${path}`);
    await loadSkills();
    await refreshStatus();
  } catch (err) {
    alert(`Failed to save skill: ${err}`);
  }
});

document.getElementById('btnObserve').addEventListener('click', () => exclusive(async () => {
  const meta = document.getElementById('obsMeta');
  const out = document.getElementById('obsOutput');
  meta.textContent = 'Observing...';
  try {
    const obs = await invoke('observe_now', { includeScreenshot: false, maxElements: 50 });
    meta.textContent = `${obs.observe_ms} ms · ${obs.elements.length} elements`;
    out.textContent = JSON.stringify(obs, null, 2);
  } catch (err) {
    meta.textContent = 'Error';
    out.textContent = String(err);
  }
}));

document.getElementById('btnSetMemory').addEventListener('click', async () => {
  const key = document.getElementById('memKey').value.trim();
  const value = document.getElementById('memVal').value;
  if (!key) return;
  try {
    await invoke('memory_set', { key, value });
  } catch (err) {
    alert(`Failed to save variable: ${err}`);
    return;
  }
  document.getElementById('memKey').value = '';
  document.getElementById('memVal').value = '';
  loadMemory();
});

document.getElementById('btnClearMemory').addEventListener('click', async () => {
  if (!confirm('Clear all working memory variables?')) return;
  await invoke('memory_clear');
  loadMemory();
});

document.getElementById('btnSaveLlm').addEventListener('click', async () => {
  const apiKey = document.getElementById('llmKey').value;
  const baseUrl = document.getElementById('llmUrl').value;
  const model = document.getElementById('llmModel').value;
  const maxTokens = parseInt(document.getElementById('llmMaxTokens').value, 10) || 2048;
  const remember = document.getElementById('chkRememberLlm').checked;
  const status = document.getElementById('llmSaveStatus');
  try {
    status.textContent = await invoke('set_llm_env', { apiKey, baseUrl, model, maxTokens, remember });
  } catch (err) {
    status.textContent = `Error: ${err}`;
    return;
  }
  document.getElementById('llmKey').value = '';
  refreshStatus();
});

document.getElementById('btnForgetLlm').addEventListener('click', async () => {
  const msg = await invoke('forget_llm_settings');
  document.getElementById('llmSaveStatus').textContent = msg;
  refreshStatus();
});

function escapeHtml(s) {
  return String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
}
function escapeAttr(s) {
  return escapeHtml(s).replace(/"/g, '&quot;');
}

// Initial boot
refreshStatus();
loadSkills();
loadMemory();
loadAgents();
