// ═══════════════════════════════════════════
//   Luo9 Bot 控制台 — 前端逻辑
// ═══════════════════════════════════════════

(function () {
  'use strict';

  // ── 状态 ───────────────────────────────
  let logSeq = 0;
  let logEntries = [];
  let logViewingFile = '';
  let logTruncated = false;
  let autoScroll = true;
  let storeData = [];
  let activeTag = 'all';
  let showBeta = false;
  let confirmResolve = null;
  let authToken = null;
  let instanceId = null;

  // ── Token 管理 ─────────────────────────
  function initToken() {
    // 1. 从 URL 参数获取 token
    const params = new URLSearchParams(window.location.search);
    const urlToken = params.get('token');

    if (urlToken) {
      // URL 中有 token，保存到 localStorage
      authToken = urlToken;
      localStorage.setItem('luo9_token', urlToken);
      // 清除 URL 中的 token 参数（避免泄露）
      const url = new URL(window.location);
      url.searchParams.delete('token');
      window.history.replaceState({}, '', url);
      return true;
    }

    // 2. 从 localStorage 获取 token
    const savedToken = localStorage.getItem('luo9_token');
    if (savedToken) {
      authToken = savedToken;
      return true;
    }

    // 3. 没有 token
    return false;
  }

  // ── 初始化 ─────────────────────────────
  document.addEventListener('DOMContentLoaded', () => {
    if (!initToken()) {
      // 没有 token，显示错误提示
      document.body.innerHTML = `
        <div style="display:flex;align-items:center;justify-content:center;height:100vh;
                    background:#fef7ff;font-family:system-ui;">
          <div style="text-align:center;padding:2rem;background:white;border-radius:16px;
                      box-shadow:0 4px 20px rgba(0,0,0,0.08);max-width:400px;">
            <div style="font-size:3rem;margin-bottom:1rem;">🔒</div>
            <h2 style="margin:0 0 0.5rem;color:#6b21a8;">需要访问令牌</h2>
            <p style="color:#666;margin:0 0 1.5rem;">
              请在 URL 中添加 <code style="background:#f3e8ff;padding:2px 6px;border-radius:4px;">?token=xxxx</code> 参数访问
            </p>
            <p style="color:#999;font-size:0.85rem;">
              首次启动时请查看控制台输出的 token 地址
            </p>
          </div>
        </div>
      `;
      return;
    }

    initTabs();
    initUpload();
    initLogs();
    initMessages();
    initConfirm();
    initDownloadProgress();
    initVisibilityHandler();
    refreshAll();

    // 本地运行时间每秒更新（不请求服务器）
    setInterval(updateLocalUptime, 1000);
    // 状态定时刷新（10 秒）
    setInterval(() => {
      if (!document.hidden) refreshStatus();
    }, 10000);
  });

  // ── API 请求辅助 ─────────────────────
  function apiUrl(path) {
    const separator = path.includes('?') ? '&' : '?';
    return `${path}${separator}token=${encodeURIComponent(authToken)}`;
  }

  // ── Tab 切换 ───────────────────────────
  function initTabs() {
    document.querySelectorAll('.tab').forEach(btn => {
      btn.addEventListener('click', () => {
        document.querySelectorAll('.tab').forEach(t => t.classList.remove('active'));
        document.querySelectorAll('.tab-content').forEach(c => c.classList.remove('active'));
        btn.classList.add('active');
        const target = document.getElementById('tab-' + btn.dataset.tab);
        if (target) target.classList.add('active');

        // 切换到日志时刷新来源列表与实时增量
        if (btn.dataset.tab === 'logs') {
          refreshLogFiles();
          refreshLogs();
        }
        // 切换到商店时加载
        if (btn.dataset.tab === 'store') refreshStore();
        // 切换到配置时加载
        if (btn.dataset.tab === 'config') refreshConfig();
        // 切换到镜像时加载
        if (btn.dataset.tab === 'mirrors') refreshMirrors();
        // 切换到定时任务时加载
        if (btn.dataset.tab === 'tasks') refreshTasks();
        // 切换到消息页时重新拉整份流水
        if (btn.dataset.tab === 'messages') refreshMessages(true);
      });
    });
  }

  // ── 全量刷新 ───────────────────────────
  function refreshAll() {
    refreshStatus();
    refreshInstalled();
    refreshStore();
    refreshLogFiles();
    refreshLogs();
  }

  // ── 状态 API ───────────────────────────
  async function refreshStatus() {
    try {
      const resp = await fetch(apiUrl('/api/status'));
      const data = await resp.json();
      // 更新启动时间戳与实例标识
      startTimestamp = data.start_timestamp;
      instanceId = typeof data.instance_id === 'number' ? data.instance_id : null;
      updateLocalUptime();

      // 更新插件数量和目录（这些元素可能不存在）
      const statPlugins = document.getElementById('stat-plugins');
      if (statPlugins) statPlugins.textContent = data.plugin_count;
      const statDir = document.getElementById('stat-dir');
      if (statDir) statDir.textContent = data.plugin_dir;

      const verEl = document.getElementById('bot-version');
      if (verEl) {
        const bot = data.bot_version || '?';
        const webui = data.webui_version || '?';
        verEl.textContent = `Bot v${bot} · WebUI v${webui}`;
      }

      // 更新 WebSocket 连接状态
      const wsStatusEl = document.getElementById('ws-status');
      const headerStatusText = document.getElementById('header-status-text');
      if (data.ws_connected) {
        if (wsStatusEl) {
          wsStatusEl.className = 'ws-status ws-connected';
          wsStatusEl.textContent = 'WS 已连接';
        }
        if (headerStatusText) {
          headerStatusText.textContent = '运行中';
        }
      } else {
        if (wsStatusEl) {
          wsStatusEl.className = 'ws-status ws-disconnected';
          wsStatusEl.textContent = 'WS 未连接';
        }
        if (headerStatusText) {
          headerStatusText.textContent = 'WS 未连接';
        }
      }
    } catch (e) {
      console.error('获取状态失败:', e);
    }
  }

  function formatUptime(secs) {
    if (secs < 60) return secs + '秒';
    if (secs < 3600) return Math.floor(secs / 60) + '分' + (secs % 60) + '秒';
    const h = Math.floor(secs / 3600);
    const m = Math.floor((secs % 3600) / 60);
    return h + '时' + m + '分';
  }

  // ── 本地运行时间更新 ─────────────────────
  let startTimestamp = 0;    // 服务器启动的 Unix 时间戳（秒）

  function updateLocalUptime() {
    if (startTimestamp === 0) return;
    const now = Math.floor(Date.now() / 1000);
    const uptime = now - startTimestamp;
    const el = document.getElementById('stat-uptime');
    if (el) el.textContent = formatUptime(Math.max(0, uptime));
  }

  // ── 页面可见性处理 ───────────────────────
  function initVisibilityHandler() {
    document.addEventListener('visibilitychange', () => {
      if (!document.hidden) {
        refreshStatus();
      }
    });
  }

  // ── 已安装插件 ─────────────────────────
  let pluginStatsData = {};

  async function refreshInstalled() {
    try {
      const [pluginsResp, statsResp] = await Promise.all([
        fetch(apiUrl('/api/plugins')),
        fetch(apiUrl('/api/plugins/stats'))
      ]);
      const plugins = await pluginsResp.json();
      const stats = await statsResp.json();

      // 构建统计索引
      pluginStatsData = {};
      stats.forEach(s => { pluginStatsData[s.name] = s; });

      // 更新圆环图
      const active = plugins.filter(p => p.active).length;
      updateDonutChart(active, plugins.length);

      const list = document.getElementById('installed-list');
      const empty = document.getElementById('installed-empty');

      if (plugins.length === 0) {
        list.innerHTML = '';
        empty.style.display = '';
        return;
      }
      empty.style.display = 'none';

      list.innerHTML = plugins.map((p, i) => {
        const stats = pluginStatsData[p.name] || {};
        const totalMessages = (stats.message_count || 0) + (stats.notice_count || 0) + (stats.meta_event_count || 0);
        const avgTime = stats.avg_response_time_ms ? stats.avg_response_time_ms.toFixed(1) : '0';
        const errorCount = stats.error_count || 0;

        return `
        <div class="plugin-item" style="animation-delay:${i * 0.05}s" data-plugin="${esc(p.name)}">
          <div class="plugin-info">
            <div class="plugin-name">
              ${esc(p.name)}
              ${p.version ? `<span class="plugin-version">v${esc(p.version)}</span>` : ''}
            </div>
            <div class="plugin-stats">
              <span class="stat-badge" title="处理消息数">📨 ${totalMessages}</span>
              <span class="stat-badge" title="平均响应时间">⚡ ${avgTime}ms</span>
              ${errorCount > 0 ? `<span class="stat-badge stat-error" title="错误次数">❌ ${errorCount}</span>` : ''}
            </div>
            <div class="plugin-file">${esc(p.file)}</div>
            ${p.load_error ? `<div class="plugin-load-error">ⓘ ${esc(p.load_error)}</div>` : ''}
            <div class="plugin-controls">
              <label class="control-label" title="优先级越高越先收到消息">
                优先级:
                <input type="number" class="priority-input" value="${p.priority || 0}" min="-100" max="100"
                       onchange="setPriority('${esc(p.name)}', this.value)">
              </label>
              <label class="control-label" title="启用后高优先级插件可阻断低优先级插件收到消息">
                <input type="checkbox" ${p.block_enabled ? 'checked' : ''}
                       onchange="setBlock('${esc(p.name)}', this.checked)">
                阻断
              </label>
            </div>
          </div>
          <div class="plugin-meta">
            ${runStateBadge(p)}
            <span class="badge ${p.enabled ? 'badge-on' : 'badge-off'}">${p.enabled ? '启用' : '禁用'}</span>
            <button class="btn btn-sm btn-accent" onclick="reloadPlugin('${esc(p.name)}')" title="热重载">重载</button>
            <button class="btn btn-sm ${p.enabled ? 'btn-danger' : 'btn-success'}"
                    onclick="togglePlugin('${esc(p.name)}', ${p.enabled})">
              ${p.enabled ? '禁用' : '启用'}
            </button>
            <button class="btn btn-sm btn-danger" onclick="deletePlugin('${esc(p.name)}')">删除</button>
          </div>
        </div>
        `;
      }).join('');
    } catch (e) {
      console.error('获取插件列表失败:', e);
    }
  }

  // 运行状态徽章：文件在、运行时不在时，优先显示加载失败的具体原因
  function runStateBadge(p) {
    if (p.active) return '<span class="badge badge-on">运行中</span>';
    if (p.enabled && p.load_error) {
      return `<span class="badge badge-warn" title="${esc(p.load_error)}">ⓘ 加载失败</span>`;
    }
    if (p.enabled) {
      return '<span class="badge badge-warn" title="插件线程已退出，可点「重载」再试">⚠ 未运行</span>';
    }
    return '<span class="badge badge-off">已停止</span>';
  }

  function updateDonutChart(active, total) {
    const percent = total > 0 ? (active / total * 100) : 0;
    const segment = document.getElementById('donut-active');
    if (segment) {
      segment.setAttribute('stroke-dasharray', `${percent} ${100 - percent}`);
    }
    const activeEl = document.getElementById('active-plugins');
    if (activeEl) {
      activeEl.textContent = active;
    }
  }

  // ── 消息流水 ───────────────────────────
  let messageSeq = 0;
  let messageRecords = [];

  function initMessages() {
    const auto = document.getElementById('msg-auto-refresh');
    const direction = document.getElementById('msg-direction');
    const keyword = document.getElementById('msg-keyword');
    if (auto) auto.addEventListener('change', () => { if (auto.checked) refreshMessages(false); });
    if (direction) direction.addEventListener('change', renderMessages);
    if (keyword) keyword.addEventListener('input', renderMessages);

    // 只在「消息」页可见、开着自动刷新、页面在前台时轮询
    setInterval(() => {
      const panel = document.getElementById('tab-messages');
      if (!panel || !panel.classList.contains('active')) return;
      if (auto && !auto.checked) return;
      if (document.hidden) return;
      refreshMessages(false);
    }, 3000);
  }

  // reset 为 true 时清空本地游标，重新拉整份缓冲（切换标签页时用）
  async function refreshMessages(reset) {
    const list = document.getElementById('msg-list');
    const empty = document.getElementById('messages-empty');
    if (!list || !empty) return;
    if (reset) {
      messageSeq = 0;
      messageRecords = [];
    }
    try {
      const resp = await fetch(apiUrl(`/api/messages?after=${messageSeq}`));
      const data = await resp.json();
      if (Array.isArray(data.records) && data.records.length > 0) {
        messageRecords = messageRecords.concat(data.records).slice(-200);
      }
      if (typeof data.last_seq === 'number') messageSeq = data.last_seq;
      renderMessages();
    } catch (e) {
      console.error('获取消息流水失败:', e);
    }
  }

  function renderMessages() {
    const list = document.getElementById('msg-list');
    const empty = document.getElementById('messages-empty');
    if (!list || !empty) return;

    const direction = document.getElementById('msg-direction')?.value || '';
    const keyword = (document.getElementById('msg-keyword')?.value || '').trim().toLowerCase();
    const rows = messageRecords.filter(record => {
      if (direction && record.direction !== direction) return false;
      if (!keyword) return true;
      return String(record.peer_id).includes(keyword)
        || String(record.sender_id).includes(keyword)
        || (record.sender_name || '').toLowerCase().includes(keyword)
        || (record.text || '').toLowerCase().includes(keyword);
    });

    const count = document.getElementById('messages-count');
    if (count) count.textContent = messageRecords.length;

    if (rows.length === 0) {
      list.innerHTML = '';
      empty.style.display = '';
      return;
    }
    empty.style.display = 'none';

    // 只有原本贴着底部才自动滚动，避免打断向上翻看
    const stick = list.scrollHeight - list.scrollTop - list.clientHeight < 24;
    list.innerHTML = rows.map(record => {
      const dirLabel = record.direction === 'in' ? '收到' : '发出';
      const chatLabel = record.chat === 'group' ? '群聊' : '私聊';
      const sender = record.direction === 'in'
        ? (record.sender_name || String(record.sender_id))
        : '洛玖';
      const text = record.text || '[非文本消息]';
      return `<div class="msg-item msg-${record.direction}">
        <span class="msg-dir">${dirLabel}</span>
        <span class="msg-badge">${chatLabel} ${record.peer_id}</span>
        <span class="msg-sender" title="${esc(sender)}">${esc(sender)}</span>
        <span class="msg-text" title="${esc(text)}">${esc(text)}</span>
        <span class="msg-time">${formatClock(record.time)}</span>
      </div>`;
    }).join('');
    if (stick) list.scrollTop = list.scrollHeight;
  }

  function formatClock(timestamp) {
    if (!timestamp) return '--:--:--';
    return new Date(timestamp * 1000).toLocaleTimeString('zh-CN', { hour12: false });
  }

  function formatNextRun(timestamp) {
    if (!timestamp) return '无匹配时间';
    return new Date(timestamp * 1000).toLocaleString('zh-CN', { hour12: false });
  }

  // 供页面上的「刷新」按钮调用
  window.refreshMessages = refreshMessages;

  // ── 定时任务 ───────────────────────────
  function shorten(text, max) {
    if (!text) return '';
    return text.length > max ? text.slice(0, max) + '…' : text;
  }

  async function refreshTasks() {
    const list = document.getElementById('tasks-list');
    const empty = document.getElementById('tasks-empty');
    if (!list || !empty) return;

    try {
      const resp = await fetch(apiUrl('/api/tasks'));
      const data = await resp.json();
      const tasks = data.tasks || [];

      const countEl = document.getElementById('tasks-count');
      if (countEl) countEl.textContent = data.total || 0;

      if (tasks.length === 0) {
        list.innerHTML = '';
        empty.style.display = '';
        return;
      }
      empty.style.display = 'none';

      list.innerHTML = tasks.map((t, i) => `
        <div class="plugin-item" style="animation-delay:${i * 0.05}s">
          <div class="plugin-info">
            <div class="plugin-name">${esc(t.name)}</div>
            <div class="plugin-stats">
              <span class="stat-badge" title="cron：秒 分 时 日 月 周">⏱ ${esc(t.cron)}</span>
              <span class="stat-badge" title="下一次触发时间">⏭ ${esc(formatNextRun(t.next_run))}</span>
            </div>
            <div class="plugin-file" title="${esc(t.payload)}">payload: ${esc(shorten(t.payload, 80)) || '（空）'}</div>
          </div>
          <div class="plugin-meta">
            <button class="btn btn-sm btn-accent" onclick="triggerTask('${esc(t.name)}')" title="立刻向插件发布一次 tick">立即触发</button>
            <button class="btn btn-sm btn-danger" onclick="cancelTask('${esc(t.name)}')">取消</button>
          </div>
        </div>
      `).join('');
    } catch (e) {
      console.error('获取定时任务失败:', e);
    }
  }

  window.triggerTask = async function (name) {
    try {
      const resp = await fetch(apiUrl(`/api/tasks/${encodeURIComponent(name)}/trigger`), { method: 'POST' });
      const data = await resp.json();
      showToast(data.message, data.ok);
      if (data.ok) refreshTasks();
    } catch (e) {
      showToast('触发失败: ' + e.message, false);
    }
  };

  window.cancelTask = async function (name) {
    const ok = await showConfirm('取消定时任务', `确定要取消任务 ${name} 吗？插件将不再收到它的 tick。`);
    if (!ok) return;

    try {
      const resp = await fetch(apiUrl(`/api/tasks/${encodeURIComponent(name)}`), { method: 'DELETE' });
      const data = await resp.json();
      showToast(data.message, data.ok);
      if (data.ok) refreshTasks();
    } catch (e) {
      showToast('取消失败: ' + e.message, false);
    }
  };

  // ── 插件商店 ───────────────────────────
  async function refreshStore() {
    const loading = document.getElementById('store-loading');
    const empty = document.getElementById('store-empty');
    const list = document.getElementById('store-list');

    loading.style.display = '';
    empty.style.display = 'none';

    try {
      const url = showBeta ? '/api/registry?include_beta=true' : '/api/registry';
      const resp = await fetch(apiUrl(url));
      if (!resp.ok) {
        throw new Error('HTTP ' + resp.status);
      }
      storeData = await resp.json();
      loading.style.display = 'none';

      if (storeData.length === 0) {
        list.innerHTML = '';
        empty.style.display = '';
        refreshUpdateAllButton();
        return;
      }

      // 收集所有 tags
      const allTags = new Set();
      storeData.forEach(p => (p.tags || []).forEach(t => allTags.add(t)));
      renderTagFilter(allTags);
      renderStoreList();
      refreshUpdateAllButton();

      // 检查测试版获取状态
      if (showBeta) {
        const betaCount = storeData.filter(p => p.has_beta).length;
        if (betaCount === 0) {
          showToast('未找到测试版插件（GitHub API 访问可能受限）', false);
        } else {
          showToast(`找到 ${betaCount} 个有测试版的插件`, true);
        }
      }
    } catch (e) {
      loading.style.display = 'none';
      list.innerHTML = `<div class="empty"><div class="icon">⚠️</div><div>加载注册表失败: ${esc(e.message)}</div></div>`;
    }
  }

  function renderTagFilter(tags) {
    const container = document.getElementById('tag-filter');
    container.innerHTML = '<button class="tag-chip active" data-tag="all">全部</button>';
    [...tags].sort().forEach(tag => {
      const btn = document.createElement('button');
      btn.className = 'tag-chip';
      btn.dataset.tag = tag;
      btn.textContent = tag;
      container.appendChild(btn);
    });

    container.querySelectorAll('.tag-chip').forEach(chip => {
      chip.addEventListener('click', () => {
        container.querySelectorAll('.tag-chip').forEach(c => c.classList.remove('active'));
        chip.classList.add('active');
        activeTag = chip.dataset.tag;
        renderStoreList();
      });
    });
  }

  // 切换测试版显示
  window.toggleBetaVersions = function () {
    showBeta = document.getElementById('showBetaToggle').checked;
    refreshStore();
  };

  // 通道类型图标
  function channelIcon(channel) {
    switch (channel) {
      case 'beta': return '🧪';
      case 'alpha': return '⚗️';
      case 'rc': return '🔬';
      case 'dev': return '🔧';
      default: return '📦';
    }
  }

  function renderStoreList() {
    const list = document.getElementById('store-list');
    const filtered = activeTag === 'all'
      ? storeData
      : storeData.filter(p => (p.tags || []).includes(activeTag));

    if (filtered.length === 0) {
      list.innerHTML = '<div class="empty"><div class="icon">🔍</div><div>该分类下暂无插件</div></div>';
      return;
    }

    list.innerHTML = filtered.map((p, i) => {
      const tagsHtml = (p.tags || []).map(t => `<span class="badge badge-tag">${esc(t)}</span>`).join(' ');
      const installed = p.installed;
      const hasUpdate = p.has_update;
      const hasBeta = p.has_beta;
      const sdkVer = p.sdk_version || '';
      const ghUrl = `https://github.com/${p.repo}`;
      const versions = p.versions || [];
      const betaVersions = p.beta_versions || [];
      const totalVersions = versions.length + betaVersions.length;
      const hasMultipleVersions = totalVersions > 1;

      // 版本选择下拉框（稳定版 + 测试版分组）
      // 已安装的插件同样要能选：换测试版不再是"卸载 → 重装"
      let versionSelect = '';
      if (hasMultipleVersions) {
        const mark = v => (v.version === p.installed_version ? ' · 当前' : '');
        let options = '';

        // 稳定版分组
        if (versions.length > 0) {
          options += '<optgroup label="稳定版">';
          options += versions.map(v =>
            `<option value="${esc(v.version)}">v${esc(v.version)} (SDK ${esc(v.sdk_version || '?')})${mark(v)}</option>`
          ).join('');
          options += '</optgroup>';
        }

        // 测试版分组
        if (showBeta && betaVersions.length > 0) {
          options += '<optgroup label="测试版">';
          options += betaVersions.map(v =>
            `<option value="${esc(v.version)}">${channelIcon(v.channel)} v${esc(v.version)} (${esc(v.channel)})${mark(v)}</option>`
          ).join('');
          options += '</optgroup>';
        }

        versionSelect = `<select class="version-select" id="ver-${esc(p.name)}">${options}</select>`;
      }

      // 根据状态显示不同按钮
      let actionBtn = '';
      if (installed) {
        if (versionSelect) {
          // 已安装 + 有多个版本：可以切到任意（测试）版本
          actionBtn = `${versionSelect}<button class="btn btn-sm btn-update" onclick="updatePlugin('${esc(p.name)}', this)">${hasUpdate ? '更新' : '切换版本'}</button>`;
        } else if (hasUpdate) {
          actionBtn = `<button class="btn btn-sm btn-update" onclick="updatePlugin('${esc(p.name)}', this)">更新</button>`;
        } else {
          actionBtn = '<span class="badge badge-on">已安装</span>';
        }
      } else {
        actionBtn = hasMultipleVersions
          ? `${versionSelect}<button class="btn btn-sm btn-accent" onclick="installPlugin('${esc(p.name)}', true, this)">安装</button>`
          : `<button class="btn btn-sm btn-accent" onclick="installPlugin('${esc(p.name)}', false, this)">安装</button>`;
      }

      // 测试版徽章
      const betaBadge = hasBeta ? '<span class="beta-badge">测试版</span>' : '';

      return `
        <div class="plugin-item" style="animation-delay:${i * 0.05}s">
          <div class="plugin-info">
            <div class="plugin-name">
              ${esc(p.name)}
              ${betaBadge}
              ${tagsHtml}
            </div>
            <div class="plugin-desc">${esc(p.description)}</div>
            ${sdkVer ? `<div class="plugin-file sdk-toggle" onclick="this.nextElementSibling.classList.toggle('show')">SDK: ${esc(sdkVer)} ▾</div><div class="sdk-details">SDK 版本: ${esc(sdkVer)}</div>` : ''}
          </div>
          <div class="plugin-meta">
            <span class="badge badge-ver">v${esc(p.latest_version)}</span>
            ${actionBtn}
            <a class="gh-link" href="${ghUrl}" target="_blank" title="GitHub">🔗</a>
          </div>
        </div>
      `;
    }).join('');
  }

  // 一键更新按钮：只统计已安装且有稳定版更新的插件
  function refreshUpdateAllButton() {
    const btn = document.getElementById('update-all-btn');
    if (!btn) return;
    const pending = storeData.filter(p => p.installed && p.has_update);
    if (pending.length === 0) {
      btn.style.display = 'none';
      btn.disabled = false;
      return;
    }
    btn.style.display = '';
    btn.disabled = false;
    btn.textContent = `⚡ 一键更新 (${pending.length})`;
  }

  // 把所有已安装插件升到最新稳定版；测试版仍需逐个在版本下拉里确认
  window.updateAllPlugins = async function () {
    const pending = storeData.filter(p => p.installed && p.has_update);
    if (pending.length === 0) {
      showToast('没有需要更新的插件', true);
      return;
    }

    const lines = pending.slice(0, 8).map(p =>
      `· ${p.name}  v${p.installed_version || '?'} → v${p.latest_version}`
    );
    if (pending.length > 8) lines.push(`… 另外 ${pending.length - 8} 个`);
    const ok = await showConfirm(
      '一键更新',
      `将把 ${pending.length} 个插件更新到最新稳定版：\n\n${lines.join('\n')}\n\n测试版不会被自动切换。`
    );
    if (!ok) return;

    const btn = document.getElementById('update-all-btn');
    btn.disabled = true;
    btn.textContent = '⏳ 更新中...';
    prepareDownloadProgress('全部插件', `准备更新 ${pending.length} 个插件...`);

    try {
      const resp = await fetch(apiUrl('/api/plugins/update-all'), { method: 'POST' });
      const data = await resp.json();
      showToast(data.message || '一键更新完成', data.ok);
      (data.results || []).filter(r => !r.ok).forEach(r => {
        console.warn('插件更新失败:', r.name, r.message);
      });
      if (data.ok) {
        updateDownloadProgress({
          plugin_name: '全部插件',
          status: 'success',
          message: data.message || '一键更新完成',
          progress: 1.0,
        });
      } else {
        reportDownloadError('全部插件', data.message || '一键更新失败');
      }
      refreshInstalled();
      refreshStore();
      refreshStatus();
    } catch (e) {
      showToast('一键更新失败: ' + e.message, false);
      reportDownloadError('全部插件', '一键更新失败: ' + e.message);
      refreshUpdateAllButton();
    }
  };

  // ── 插件操作 ───────────────────────────
  window.togglePlugin = async function (name, enabled) {
    const action = enabled ? '禁用' : '启用';
    const ok = await showConfirm(`${action}插件`, `确定要${action}插件 ${name} 吗？`);
    if (!ok) return;

    const endpoint = enabled ? 'disable' : 'enable';
    try {
      const resp = await fetch(apiUrl(`/api/plugins/${encodeURIComponent(name)}/${endpoint}`), { method: 'POST' });
      const data = await resp.json();
      showToast(data.message, data.ok);
      if (data.ok) refreshInstalled();
    } catch (e) {
      showToast('请求失败: ' + e.message, false);
    }
  };

  window.reloadPlugin = async function (name) {
    const ok = await showConfirm('热重载插件', `确定要热重载插件 ${name} 吗？`);
    if (!ok) return;

    try {
      const resp = await fetch(apiUrl(`/api/plugins/${encodeURIComponent(name)}/reload`), { method: 'POST' });
      const data = await resp.json();
      showToast(data.message, data.ok);
      if (data.ok) refreshInstalled();
    } catch (e) {
      showToast('请求失败: ' + e.message, false);
    }
  };

  window.setPriority = async function (name, value) {
    const priority = parseInt(value, 10);
    if (isNaN(priority)) return;

    try {
      const resp = await fetch(apiUrl(`/api/plugins/${encodeURIComponent(name)}/priority`), {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ priority }),
      });
      const data = await resp.json();
      showToast(data.message, data.ok);
    } catch (e) {
      showToast('请求失败: ' + e.message, false);
    }
  };

  window.setBlock = async function (name, blockEnabled) {
    try {
      const resp = await fetch(apiUrl(`/api/plugins/${encodeURIComponent(name)}/block`), {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ block_enabled: blockEnabled }),
      });
      const data = await resp.json();
      showToast(data.message, data.ok);
    } catch (e) {
      showToast('请求失败: ' + e.message, false);
    }
  };

  window.deletePlugin = async function (name) {
    const ok = await showConfirm('删除插件', `确定要删除插件 ${name} 吗？此操作不可撤销。`);
    if (!ok) return;

    try {
      const resp = await fetch(apiUrl(`/api/plugins/${encodeURIComponent(name)}`), { method: 'DELETE' });
      const data = await resp.json();
      showToast(data.message, data.ok);
      if (data.ok) {
        refreshInstalled();
        refreshStatus();
      }
    } catch (e) {
      showToast('请求失败: ' + e.message, false);
    }
  };

  // 安装/更新按钮的忙碌态只作用于触发按钮本身，确认弹窗按钮保持固定文案
  function setPluginActionBusy(btn, label) {
    if (!btn) return '';
    const original = btn.textContent;
    btn.disabled = true;
    btn.textContent = label;
    return original;
  }

  function restorePluginAction(btn, label) {
    if (!btn) return;
    btn.disabled = false;
    if (label) btn.textContent = label;
  }

  window.installPlugin = async function (name, hasVersionSelect, btn) {
    let version = '';
    if (hasVersionSelect) {
      const sel = document.getElementById('ver-' + name);
      if (sel) version = sel.value;
    }

    // 检查是否为测试版
    const isBeta = version.includes('alpha') || version.includes('beta') ||
      version.includes('rc') || version.includes('dev');

    const verLabel = version ? ` v${version}` : '';
    let confirmMsg = `确定要从注册表安装插件 ${name}${verLabel} 吗？`;

    if (isBeta) {
      confirmMsg = `⚠️ 即将安装测试版插件 ${name}${verLabel}\n\n测试版可能存在不稳定因素，是否继续？`;
    }

    const ok = await showConfirm('安装插件', confirmMsg);
    if (!ok) return;

    const originalLabel = setPluginActionBusy(btn, '安装中...');
    try {
      let url = `/api/plugins/install/${encodeURIComponent(name)}`;
      if (version) url += `?version=${encodeURIComponent(version)}`;

      prepareDownloadProgress(name);

      const resp = await fetch(apiUrl(url), { method: 'POST' });
      const data = await resp.json();
      showToast(data.message, data.ok);
      if (data.ok) {
        updateDownloadProgress({
          plugin_name: name,
          status: 'success',
          message: data.message || '安装成功',
          progress: 1.0,
        });
        refreshInstalled();
        refreshStore();
        refreshStatus();
      } else {
        reportDownloadError(name, data.message || '安装失败');
        restorePluginAction(btn, originalLabel);
      }
    } catch (e) {
      showToast('请求失败: ' + e.message, false);
      reportDownloadError(name, '请求失败: ' + e.message);
      restorePluginAction(btn, originalLabel);
    }
  };

  window.updatePlugin = async function (name, btn) {
    const select = document.getElementById('ver-' + name);
    const version = select ? select.value : '';
    const isBeta = /alpha|beta|rc|dev/.test(version);
    const target = version ? 'v' + version : '最新稳定版';
    const warning = isBeta ? '\n\n⚠️ 这是测试版，可能不稳定。' : '';
    const ok = await showConfirm('更新插件', `确定要把插件 ${name} 更新到 ${target} 吗？${warning}`);
    if (!ok) return;

    const originalLabel = setPluginActionBusy(btn, '更新中...');
    try {
      prepareDownloadProgress(name);

      let url = `/api/plugins/${encodeURIComponent(name)}/update`;
      if (version) url += `?version=${encodeURIComponent(version)}`;
      const resp = await fetch(apiUrl(url), { method: 'POST' });
      const data = await resp.json();
      showToast(data.message, data.ok);

      if (data.ok) {
        updateDownloadProgress({
          plugin_name: name,
          status: 'success',
          message: data.message || '更新成功',
          progress: 1.0,
        });
        refreshInstalled();
        refreshStore();
        refreshStatus();
      } else {
        reportDownloadError(name, data.message || '更新失败');
        restorePluginAction(btn, originalLabel);
      }
    } catch (e) {
      showToast('请求失败: ' + e.message, false);
      reportDownloadError(name, '请求失败: ' + e.message);
      restorePluginAction(btn, originalLabel);
    }
  };

  // ── 下载进度 ───────────────────────────
  let downloadEventSource = null;
  let progressHideTimer = null;
  let downloadGroups = new Map();
  let downloadPanelCollapsed = false;

  function initDownloadProgress() {
    // 建立 SSE 连接接收下载进度
    function connectSSE() {
      if (downloadEventSource) {
        downloadEventSource.close();
      }

      downloadEventSource = new EventSource(apiUrl('/api/download-progress'));

      downloadEventSource.onmessage = function (event) {
        try {
          const progress = JSON.parse(event.data);
          if (!progress || !progress.plugin_name) return;
          // 重启进度由独立面板展示，不混入下载任务列表
          if (progress.plugin_name === 'system' && progress.status === 'restarting') return;
          updateDownloadProgress(progress);
        } catch (e) {
          console.error('解析下载进度失败:', e);
        }
      };

      downloadEventSource.onerror = function () {
        // EventSource 自带重连；关闭后只保留一条重连路径，避免叠加连接
        if (downloadEventSource) {
          downloadEventSource.close();
          downloadEventSource = null;
        }
        setTimeout(connectSSE, 5000);
      };
    }

    connectSSE();
  }

  function sourceHostLabel(sourceUrl) {
    try {
      return new URL(sourceUrl).hostname || sourceUrl;
    } catch (e) {
      return sourceUrl;
    }
  }

  function ensureDownloadPanel() {
    let panel = document.getElementById('download-progress');
    if (panel) return panel;

    panel = document.createElement('div');
    panel.id = 'download-progress';
    panel.className = 'download-progress show';
    panel.innerHTML = `
      <div class="download-progress-header">
        <span class="download-progress-icon">📦</span>
        <div class="download-progress-heading">
          <span class="download-progress-title">下载任务</span>
          <span class="download-progress-summary" id="download-progress-summary"></span>
        </div>
        <button class="download-progress-close" title="关闭" onclick="closeDownloadProgress()">×</button>
      </div>
      <div class="download-progress-groups" id="download-progress-groups"></div>
    `;
    document.body.appendChild(panel);
    return panel;
  }

  function showDownloadPanel() {
    const panel = ensureDownloadPanel();
    panel.classList.add('show');
    downloadPanelCollapsed = false;
  }

  function createDownloadGroup(key) {
    ensureDownloadPanel();
    const list = document.getElementById('download-progress-groups');

    const el = document.createElement('section');
    el.className = 'download-group is-downloading';

    const header = document.createElement('div');
    header.className = 'download-group-header';
    const name = document.createElement('span');
    name.className = 'download-group-name';
    name.textContent = key;
    name.title = key;
    const status = document.createElement('span');
    status.className = 'download-group-status';
    header.append(name, status);

    const message = document.createElement('div');
    message.className = 'download-group-message';

    const sources = document.createElement('div');
    sources.className = 'download-source-list';

    const errors = document.createElement('div');
    errors.className = 'download-group-errors';

    el.append(header, message, sources, errors);
    list.appendChild(el);

    const group = {
      key,
      status: 'downloading',
      message: '',
      errors: [],
      sources: new Map(),
      el,
      statusEl: status,
      messageEl: message,
      sourcesEl: sources,
      errorsEl: errors,
    };
    downloadGroups.set(key, group);
    return group;
  }

  function createDownloadSource(group, sourceUrl) {
    const el = document.createElement('div');
    el.className = 'download-source is-downloading';

    const head = document.createElement('div');
    head.className = 'download-source-head';
    const host = document.createElement('span');
    host.className = 'download-source-host';
    host.textContent = sourceHostLabel(sourceUrl);
    host.title = sourceUrl;
    const percent = document.createElement('span');
    percent.className = 'download-source-percent';
    head.append(host, percent);

    const track = document.createElement('div');
    track.className = 'download-source-bar-track';
    const bar = document.createElement('div');
    bar.className = 'download-source-bar';
    track.appendChild(bar);

    const message = document.createElement('div');
    message.className = 'download-source-message';

    el.append(head, track, message);
    group.sourcesEl.appendChild(el);

    const source = {
      key: sourceUrl,
      status: 'downloading',
      message: '',
      progress: null,
      el,
      percentEl: percent,
      trackEl: track,
      barEl: bar,
      messageEl: message,
    };
    group.sources.set(sourceUrl, source);
    return source;
  }

  function renderDownloadGroup(group) {
    group.el.classList.remove('is-downloading', 'is-success', 'is-error');
    group.el.classList.add('is-' + group.status);

    group.statusEl.className = 'download-group-status ' + group.status;
    if (group.status === 'error') {
      group.statusEl.textContent = '失败';
    } else if (group.status === 'success') {
      group.statusEl.textContent = group.errors.length > 0 ? '完成（有失败记录）' : '已完成';
    } else {
      group.statusEl.textContent = '下载中';
    }

    group.messageEl.textContent = group.message || '';
    group.messageEl.style.display = group.message ? '' : 'none';

    group.errorsEl.replaceChildren();
    group.errors.forEach(text => {
      const item = document.createElement('div');
      item.className = 'download-progress-error';
      item.textContent = text;
      group.errorsEl.appendChild(item);
    });
  }

  function renderDownloadSource(source) {
    source.el.classList.remove('is-downloading', 'is-success', 'is-error', 'is-cancelled');
    source.el.classList.add('is-' + source.status);

    const hasProgress = source.progress !== null && source.progress !== undefined;
    const indeterminate = !hasProgress && source.status === 'downloading';
    source.trackEl.classList.toggle('is-indeterminate', indeterminate);
    if (hasProgress) {
      const percent = Math.max(0, Math.min(100, Math.round(source.progress * 100)));
      source.barEl.style.width = percent + '%';
    } else if (!indeterminate) {
      source.barEl.style.width = '0%';
    }

    if (source.status === 'success') {
      source.percentEl.textContent = '成功';
    } else if (source.status === 'error') {
      source.percentEl.textContent = '失败';
    } else if (source.status === 'cancelled') {
      source.percentEl.textContent = '未采用';
    } else if (hasProgress) {
      source.percentEl.textContent = Math.round(source.progress * 100) + '%';
    } else {
      source.percentEl.textContent = '下载中';
    }

    source.messageEl.textContent = source.message || '';
    source.messageEl.title = source.message || '';
  }

  function cancelPendingSources(group) {
    group.sources.forEach(source => {
      if (source.status === 'downloading') {
        source.status = 'cancelled';
        source.message = '已停止，未采用该来源';
        renderDownloadSource(source);
      }
    });
  }

  function normalizeDownloadStatus(status) {
    if (status === 'success' || status === 'error') return status;
    return 'downloading';
  }

  function updateDownloadProgress(progress) {
    if (!progress || !progress.plugin_name) return;
    const key = progress.plugin_name;
    const isNewGroup = !downloadGroups.has(key);
    let group = downloadGroups.get(key);
    if (!group) {
      group = createDownloadGroup(key);
    }

    const status = normalizeDownloadStatus(progress.status);
    if (progress.source) {
      let source = group.sources.get(progress.source);
      if (!source) {
        source = createDownloadSource(group, progress.source);
      }
      source.status = status;
      if (progress.message) source.message = progress.message;
      if (progress.progress !== null && progress.progress !== undefined) {
        source.progress = progress.progress;
      }
      renderDownloadSource(source);
      // 任一来源成功即代表竞争结束，其余仍在进行的来源不会再被采用
      if (status === 'success') {
        cancelPendingSources(group);
      }
    } else {
      group.status = status;
      if (progress.message) group.message = progress.message;
      if (status === 'success' || status === 'error') {
        cancelPendingSources(group);
      }
      if (status === 'error') {
        const text = progress.message || '操作失败';
        if (!group.errors.includes(text)) {
          group.errors.push(text);
        }
      }
      renderDownloadGroup(group);
    }

    // 新任务、错误和未手动关闭时展示面板；用户关闭后只继续更新数据，不弹出旧任务
    if (isNewGroup || status === 'error' || !downloadPanelCollapsed) {
      showDownloadPanel();
    }
    refreshDownloadPanelState();
  }

  function refreshDownloadPanelState() {
    const groups = Array.from(downloadGroups.values());
    if (groups.length === 0) {
      hideDownloadProgress();
      return;
    }

    const summary = document.getElementById('download-progress-summary');
    if (summary) {
      const active = groups.filter(group => group.status === 'downloading').length;
      const failed = groups.filter(group => group.errors.length > 0).length;
      const parts = [];
      if (active > 0) parts.push(active + ' 个进行中');
      if (failed > 0) parts.push(failed + ' 个有失败记录');
      if (active === 0 && failed === 0) parts.push(groups.length + ' 个已完成');
      summary.textContent = parts.join(' · ');
    }

    const hasErrors = groups.some(group => group.errors.length > 0);
    const allTerminal = groups.every(group => group.status === 'success' || group.status === 'error');
    if (allTerminal && !hasErrors) {
      scheduleHideDownloadProgress(3000);
    } else if (progressHideTimer) {
      clearTimeout(progressHideTimer);
      progressHideTimer = null;
    }
  }

  function scheduleHideDownloadProgress(delay) {
    if (progressHideTimer) clearTimeout(progressHideTimer);
    progressHideTimer = setTimeout(() => {
      progressHideTimer = null;
      const groups = Array.from(downloadGroups.values());
      if (groups.some(group => group.status === 'downloading' || group.errors.length > 0)) {
        return;
      }
      clearDownloadPanelContent();
      hideDownloadProgress();
    }, delay);
  }

  function clearDownloadPanelContent() {
    downloadGroups.clear();
    const list = document.getElementById('download-progress-groups');
    if (list) list.replaceChildren();
  }

  function hideDownloadProgress() {
    if (progressHideTimer) {
      clearTimeout(progressHideTimer);
      progressHideTimer = null;
    }
    const panel = document.getElementById('download-progress');
    if (panel) {
      panel.classList.remove('show');
    }
  }

  function prepareDownloadProgress(pluginName, message) {
    updateDownloadProgress({
      plugin_name: pluginName,
      status: 'downloading',
      message: message || '准备中...',
      progress: null,
    });
  }

  function reportDownloadError(pluginName, message) {
    updateDownloadProgress({
      plugin_name: pluginName,
      status: 'error',
      message: message || '操作失败',
      progress: null,
    });
  }

  window.closeDownloadProgress = function () {
    downloadPanelCollapsed = true;
    Array.from(downloadGroups.values()).forEach(group => {
      group.errors = [];
      if (group.status !== 'downloading') {
        group.el.remove();
        downloadGroups.delete(group.key);
      } else {
        renderDownloadGroup(group);
      }
    });
    hideDownloadProgress();
  };

  // ── 上传 ───────────────────────────────
  function initUpload() {
    const zone = document.getElementById('upload-zone');
    const input = document.getElementById('upload-input');

    zone.addEventListener('click', () => input.click());

    zone.addEventListener('dragover', e => {
      e.preventDefault();
      zone.classList.add('dragover');
    });

    zone.addEventListener('dragleave', () => {
      zone.classList.remove('dragover');
    });

    zone.addEventListener('drop', e => {
      e.preventDefault();
      zone.classList.remove('dragover');
      uploadFiles(e.dataTransfer.files);
    });

    input.addEventListener('change', () => {
      if (input.files.length > 0) uploadFiles(input.files);
      input.value = '';
    });
  }

  const UPLOAD_EXTENSIONS = ['.dll', '.so', '.py', '.jar', '.js'];

  function isUploadablePluginFile(name) {
    const lower = name.toLowerCase();
    const base = lower.endsWith('.disabled') ? lower.slice(0, -'.disabled'.length) : lower;
    return UPLOAD_EXTENSIONS.some(ext => base.endsWith(ext));
  }

  async function uploadFiles(files) {
    const formData = new FormData();
    let count = 0;
    for (const f of files) {
      if (!isUploadablePluginFile(f.name)) continue;
      formData.append('file', f);
      count++;
    }
    if (count === 0) {
      showToast('请选择 .dll / .so / .py / .jar / .js 插件文件', false);
      return;
    }

    try {
      const resp = await fetch(apiUrl('/api/plugins/upload'), { method: 'POST', body: formData });
      const data = await resp.json();
      showToast(data.message, data.ok);
      refreshInstalled();
      refreshStatus();
    } catch (e) {
      showToast('上传失败: ' + e.message, false);
    }
  }

  // ── 重启功能 ───────────────────────────
  // 重启后旧 WebUI 会随进程退出；前端轮询 /api/status 的实例标识，
  // 确认新实例就绪后再刷新页面，不再依赖连接断开后的固定延时重载。
  const RESTART_POLL_INTERVAL_MS = 1000;
  const RESTART_POLL_TIMEOUT_MS = 60000;
  let restartPollTimer = null;

  async function fetchCurrentInstanceId() {
    if (instanceId !== null) return instanceId;
    try {
      const resp = await fetch(apiUrl('/api/status'), { cache: 'no-store' });
      if (!resp.ok) return null;
      const data = await resp.json();
      if (typeof data.instance_id === 'number') {
        instanceId = data.instance_id;
        startTimestamp = data.start_timestamp;
        return instanceId;
      }
    } catch (e) {
      console.error('获取当前实例标识失败:', e);
    }
    return null;
  }

  function setRestartButtonDisabled(disabled) {
    document.querySelectorAll('.btn-restart').forEach(btn => {
      btn.disabled = disabled;
    });
  }

  function clearRestartPolling() {
    if (restartPollTimer) {
      clearTimeout(restartPollTimer);
      restartPollTimer = null;
    }
  }

  window.restartBot = async function () {
    const ok = await showConfirm('重启确认', '确定要重启程序吗？所有插件将被重新加载。');
    if (!ok) return;

    const previousInstanceId = await fetchCurrentInstanceId();
    if (previousInstanceId === null) {
      showToast('无法确认当前实例状态，请刷新页面后重试', false);
      return;
    }

    clearRestartPolling();
    setRestartButtonDisabled(true);
    showRestartProgress();
    updateRestartProgress('restarting', '正在重启，等待服务恢复...', 0);

    try {
      const resp = await fetch(apiUrl('/api/restart'), { method: 'POST' });
      const data = await resp.json();
      if (!data.ok) {
        showToast('重启失败: ' + data.message, false);
        updateRestartProgress('error', '重启失败: ' + data.message, null);
        setRestartButtonDisabled(false);
        return;
      }
      showToast('重启指令已发送', true);
      waitForRestart(previousInstanceId, Date.now());
    } catch (e) {
      showToast('重启请求失败: ' + e.message, false);
      updateRestartProgress('error', '重启请求失败: ' + e.message, null);
      setRestartButtonDisabled(false);
    }
  };

  // 宿主自更新：检查 GitHub Release，下载当前平台二进制并暂存，再复用重启流程替换
  window.updateHost = async function () {
    const btn = document.getElementById('host-update-btn');
    const originalLabel = btn ? btn.textContent : '';
    if (btn) {
      btn.disabled = true;
      btn.textContent = '检查中...';
    }
    let restarting = false;
    let downloading = false;
    try {
      const checkResp = await fetch(apiUrl('/api/host-update/check'), { cache: 'no-store' });
      const check = await checkResp.json();
      if (!check.ok) {
        showToast(check.message || '检查更新失败', false);
        return;
      }
      if (!check.has_update) {
        showToast(`当前已是最新版本 v${check.current_version}`, true);
        return;
      }
      const confirmed = await showConfirm(
        '更新宿主程序',
        `发现新版本 v${check.latest_version}（当前 v${check.current_version}）。\n下载完成后会重启程序并重新加载所有插件，是否继续？`
      );
      if (!confirmed) return;
      const previousInstanceId = await fetchCurrentInstanceId();
      if (previousInstanceId === null) {
        showToast('无法确认当前实例状态，请刷新页面后重试', false);
        return;
      }
      downloading = true;
      if (btn) btn.textContent = '下载中...';
      prepareDownloadProgress('宿主更新', `正在下载 v${check.latest_version}...`);
      const applyResp = await fetch(apiUrl('/api/host-update/apply'), { method: 'POST' });
      const apply = await applyResp.json();
      if (!apply.ok) {
        const message = apply.message || '宿主更新失败';
        showToast(message, false);
        reportDownloadError('宿主更新', message);
        return;
      }
      updateDownloadProgress({
        plugin_name: '宿主更新',
        status: 'success',
        message: apply.message || '宿主更新已就绪',
        progress: 1.0,
      });
      showToast(apply.message, true);
      restarting = true;
      if (btn) btn.textContent = originalLabel;
      clearRestartPolling();
      setRestartButtonDisabled(true);
      showRestartProgress();
      updateRestartProgress('restarting', '更新已下载，正在重启...', 0);
      const restartResp = await fetch(apiUrl('/api/restart'), { method: 'POST' });
      const restartData = await restartResp.json();
      if (!restartData.ok) {
        restarting = false;
        const message = '重启失败: ' + restartData.message;
        showToast(message, false);
        updateRestartProgress('error', message, null);
        setRestartButtonDisabled(false);
        return;
      }
      waitForRestart(previousInstanceId, Date.now());
    } catch (e) {
      if (downloading) reportDownloadError('宿主更新', '更新请求失败: ' + e.message);
      showToast('宿主更新请求失败: ' + e.message, false);
    } finally {
      if (!restarting && btn) {
        btn.disabled = false;
        btn.textContent = originalLabel;
      }
    }
  };
  function waitForRestart(previousInstanceId, startedAt) {
    const poll = async () => {
      restartPollTimer = null;
      if (Date.now() - startedAt >= RESTART_POLL_TIMEOUT_MS) {
        updateRestartProgress('error', '重启超时，请查看日志后手动刷新页面', null);
        showToast('重启超时，请查看日志后手动刷新页面', false);
        setRestartButtonDisabled(false);
        return;
      }

      try {
        const resp = await fetch(apiUrl('/api/status'), { cache: 'no-store' });
        if (resp.status === 401) {
          // 旧实例不会拒绝当前 token，出现 401 说明新实例已启动且换了访问令牌
          updateRestartProgress('success', '重启完成，访问令牌已更新，请查看启动日志中的新地址', 1);
          showToast('重启完成，请使用启动日志中的新访问地址', true);
          return;
        }
        if (resp.ok) {
          const data = await resp.json();
          if (typeof data.instance_id === 'number' && data.instance_id !== previousInstanceId) {
            updateRestartProgress('success', '重启完成，正在刷新页面...', 1);
            setTimeout(() => window.location.reload(), 800);
            return;
          }
        }
      } catch (e) {
        // 重启窗口期服务不可达属于正常现象，继续等待新实例
      }

      restartPollTimer = setTimeout(poll, RESTART_POLL_INTERVAL_MS);
    };
    poll();
  }

  function showRestartProgress() {
    const panel = document.getElementById('restart-progress');
    if (panel) {
      panel.classList.add('show');
    }
  }

  function updateRestartProgress(status, message, progress) {
    const panel = document.getElementById('restart-progress');
    const title = document.getElementById('restart-progress-title');
    const bar = document.getElementById('restart-progress-bar');
    const messageEl = document.getElementById('restart-progress-message');

    if (panel) panel.classList.toggle('is-settled', status !== 'restarting');
    if (title) {
      title.textContent = status === 'success' ? '重启完成' : status === 'error' ? '重启未完成' : '正在重启';
    }
    if (bar) {
      bar.classList.remove('error', 'success');
      if (status === 'error') bar.classList.add('error');
      else if (status === 'success') bar.classList.add('success');
      if (progress !== null && progress !== undefined) {
        bar.style.width = `${Math.round(progress * 100)}%`;
      }
    }
    if (messageEl) {
      messageEl.classList.remove('error', 'success');
      if (status === 'error') messageEl.classList.add('error');
      else if (status === 'success') messageEl.classList.add('success');
      messageEl.textContent = message;
    }
  }

  // ── 日志 ───────────────────────────────
  // 服务端按 seq 增量下发；本地留一份，筛选时不用重新请求。
  const LOG_LEVEL_RANK = { TRACE: 0, DEBUG: 1, INFO: 2, WARN: 3, ERROR: 4 };
  const LOG_LEVEL_TAGS = { T: 'TRACE', D: 'DEBUG', I: 'INFO', W: 'WARN', E: 'ERROR' };
  const LOG_MAX_ENTRIES = 1000;

  function logLevelOf(text) {
    const match = text.match(/^\[[^\]]+\] \[([TDIWE])\]/);
    return match ? (LOG_LEVEL_TAGS[match[1]] || 'INFO') : 'INFO';
  }

  function renderLogs() {
    const box = document.getElementById('log-box');
    const minRank = LOG_LEVEL_RANK[document.getElementById('log-level-filter').value] ?? 0;
    const keyword = document.getElementById('log-keyword').value.trim().toLowerCase();
    const fragment = document.createDocumentFragment();
    let shown = 0;
    for (const entry of logEntries) {
      const level = logLevelOf(entry.text);
      if ((LOG_LEVEL_RANK[level] ?? 0) < minRank) continue;
      if (keyword && !entry.text.toLowerCase().includes(keyword)) continue;
      const div = document.createElement('div');
      div.className = 'log-line log-' + level;
      div.textContent = entry.text;
      fragment.appendChild(div);
      shown += 1;
    }
    box.replaceChildren(fragment);
    const sourceNote = logViewingFile && logTruncated ? '（文件末尾，已截断）' : '';
    document.getElementById('log-count').textContent = shown + ' / ' + logEntries.length + ' 行' + sourceNote;
    if (autoScroll) box.scrollTop = box.scrollHeight;
  }

  async function refreshLogs() {
    // 查看历史文件时暂停实时增量，避免新日志覆盖历史视图
    if (logViewingFile) return;
    try {
      const resp = await fetch(apiUrl(`/api/logs?after=${logSeq}`));
      const data = await resp.json();
      if (!data.entries || data.entries.length === 0) return;
      logEntries.push(...data.entries);
      if (logEntries.length > LOG_MAX_ENTRIES) {
        logEntries = logEntries.slice(logEntries.length - LOG_MAX_ENTRIES);
      }
      logSeq = data.last_seq ?? logSeq;
      renderLogs();
    } catch (e) {
      console.error('获取日志失败:', e);
    }
  }

  function formatFileSize(bytes) {
    if (bytes < 1024) return bytes + ' B';
    if (bytes < 1024 * 1024) return (bytes / 1024).toFixed(1) + ' KB';
    return (bytes / (1024 * 1024)).toFixed(1) + ' MB';
  }

  async function refreshLogFiles() {
    const select = document.getElementById('log-file-select');
    if (!select) return;
    try {
      const resp = await fetch(apiUrl('/api/logs/files'));
      const data = await resp.json();
      if (!resp.ok) return;
      const files = data.files || [];
      select.replaceChildren();
      const liveOption = document.createElement('option');
      liveOption.value = '';
      liveOption.textContent = '实时日志（内存缓冲）';
      select.appendChild(liveOption);
      for (const file of files) {
        const option = document.createElement('option');
        option.value = file.name;
        const currentTag = file.current ? '（当前）' : '';
        option.textContent = `历史文件：${file.name}${currentTag} · ${formatFileSize(file.size)}`;
        select.appendChild(option);
      }
      if (logViewingFile && !files.some(file => file.name === logViewingFile)) {
        // 选中的历史文件已被轮转/清理时退回实时日志
        logViewingFile = '';
        logTruncated = false;
        logEntries = [];
        logSeq = 0;
        refreshLogs();
      }
      select.value = logViewingFile;
    } catch (e) {
      console.error('获取历史日志列表失败:', e);
    }
  }

  async function loadLogFile(name) {
    try {
      const resp = await fetch(apiUrl('/api/logs/file?name=' + encodeURIComponent(name)));
      const data = await resp.json();
      if (!resp.ok) {
        showToast(data.message || '读取历史日志失败', false);
        return;
      }
      logEntries = (data.content || '')
        .split('\n')
        .filter(line => line.length > 0)
        .map((text, index) => ({ seq: index + 1, text }));
      logTruncated = !!data.truncated;
      renderLogs();
      if (logTruncated) {
        showToast('文件较大，仅显示末尾 ' + logEntries.length + ' 行', true);
      }
    } catch (e) {
      showToast('读取历史日志失败: ' + e.message, false);
    }
  }

  function initLogs() {
    const checkbox = document.getElementById('log-auto-scroll');
    checkbox.addEventListener('change', () => { autoScroll = checkbox.checked; });
    document.getElementById('log-level-filter').addEventListener('change', renderLogs);
    document.getElementById('log-keyword').addEventListener('input', renderLogs);
    document.getElementById('log-file-select').addEventListener('change', event => {
      logViewingFile = event.target.value;
      logTruncated = false;
      logEntries = [];
      logSeq = 0;
      if (logViewingFile) {
        loadLogFile(logViewingFile);
      } else {
        refreshLogs();
      }
    });
    document.getElementById('log-refresh-btn').addEventListener('click', () => {
      refreshLogFiles();
      if (logViewingFile) {
        loadLogFile(logViewingFile);
        return;
      }
      logEntries = [];
      logSeq = 0;
      refreshLogs();
    });
    document.getElementById('log-clear-btn').addEventListener('click', () => {
      logEntries = [];
      logTruncated = false;
      renderLogs();
    });
    document.getElementById('log-copy-btn').addEventListener('click', async () => {
      const text = logEntries.map(entry => entry.text).join('\n');
      try {
        await navigator.clipboard.writeText(text);
        showToast('已复制 ' + logEntries.length + ' 行日志', true);
      } catch (e) {
        showToast('复制失败: ' + e.message, false);
      }
    });
  }

  // 定时拉取日志
  setInterval(() => {
    if (document.hidden) return;
    const logsTab = document.getElementById('tab-logs');
    if (logsTab && logsTab.classList.contains('active')) {
      refreshLogs();
    }
  }, 3000);

  // ── Toast ──────────────────────────────
  let toastTimer = null;
  function showToast(message, ok) {
    const toast = document.getElementById('toast');
    toast.textContent = message;
    toast.className = 'toast ' + (ok ? 'toast-ok' : 'toast-err');
    // 触发 reflow 以重新播放动画
    void toast.offsetWidth;
    toast.classList.add('show');
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(() => {
      toastTimer = null;
      toast.classList.remove('show');
    }, ok ? 3000 : 6000);
  }
  window.showToast = showToast;

  // ── Confirm Dialog ─────────────────────
  function initConfirm() {
    document.getElementById('confirm-cancel').addEventListener('click', () => {
      closeConfirm(false);
    });
    document.getElementById('confirm-ok').addEventListener('click', () => {
      closeConfirm(true);
    });
    document.getElementById('confirm-overlay').addEventListener('click', e => {
      if (e.target === e.currentTarget) closeConfirm(false);
    });
  }

  function showConfirm(title, message) {
    return new Promise(resolve => {
      document.getElementById('confirm-title').textContent = title;
      document.getElementById('confirm-message').textContent = message;
      document.getElementById('confirm-overlay').classList.add('show');
      confirmResolve = resolve;
    });
  }

  function closeConfirm(result) {
    document.getElementById('confirm-overlay').classList.remove('show');
    if (confirmResolve) {
      confirmResolve(result);
      confirmResolve = null;
    }
  }

  // ── 工具 ───────────────────────────────
  function esc(str) {
    if (!str) return '';
    return str.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
  }

  // ── 镜像管理 ───────────────────────────
  let mirrorsData = null;

  async function refreshMirrors() {
    try {
      // 获取镜像状态
      const resp = await fetch(apiUrl('/api/mirrors'));
      mirrorsData = await resp.json();

      // 渲染当前选择的镜像
      renderCurrentMirror(mirrorsData.user_selected_mirror);

      // 渲染 Raw 镜像列表
      renderMirrorList('raw-mirrors-list', mirrorsData.raw_mirrors || [], 'raw');

      // 渲染 Release 镜像列表
      renderMirrorList('release-mirrors-list', mirrorsData.release_mirrors || [], 'release');

      // 更新最后检查时间
      const lastCheckEl = document.getElementById('mirror-last-check');
      if (lastCheckEl) {
        if (mirrorsData.last_check !== null && mirrorsData.last_check !== undefined) {
          lastCheckEl.textContent = `上次检查: ${formatUptime(mirrorsData.last_check)}前`;
        } else {
          lastCheckEl.textContent = '镜像检查尚未完成';
        }
      }
    } catch (e) {
      console.error('获取镜像状态失败:', e);
    }
  }

  function renderCurrentMirror(userSelected) {
    const container = document.getElementById('current-mirror');
    if (!container) return;

    if (userSelected) {
      // 从 URL 中提取镜像主机名
      let displayName = userSelected;
      try {
        const url = new URL(userSelected);
        displayName = url.hostname;
      } catch (e) {
        // 保持原始显示
      }
      container.innerHTML = `
        <span class="mirror-status mirror-selected">手动选择: ${esc(displayName)}</span>
        <span class="mirror-url-full">${esc(userSelected)}</span>
        <button class="btn btn-sm" onclick="clearMirrorSelection()">恢复自动选择</button>
      `;
    } else {
      container.innerHTML = `
        <span class="mirror-status">自动选择最优镜像（按延迟排序）</span>
        <button class="btn btn-sm" onclick="clearMirrorSelection()">恢复自动选择</button>
      `;
    }
  }

  function renderMirrorList(containerId, mirrors, mirrorType) {
    const container = document.getElementById(containerId);
    if (!container) return;

    if (mirrors.length === 0) {
      container.innerHTML = '<div class="mirror-empty">暂无可用镜像</div>';
      return;
    }

    container.innerHTML = mirrors.map((mirror, index) => {
      const latency = mirror.latency_ms || 0;
      const latencyClass = latency < 500 ? 'fast' : latency < 1000 ? 'medium' : 'slow';

      return `
        <div class="mirror-item">
          <div class="mirror-info">
            <span class="mirror-rank">#${index + 1}</span>
            <span class="mirror-url">${esc(mirror.url)}</span>
            <span class="mirror-latency ${latencyClass}">${latency}ms</span>
          </div>
          <button class="btn btn-sm btn-accent" onclick="selectMirror('${esc(mirror.url)}', '${mirrorType}')">
            选择
          </button>
        </div>
      `;
    }).join('');
  }

  window.selectMirror = async function (mirror, mirrorType) {
    try {
      const resp = await fetch(apiUrl('/api/mirrors/select'), {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ mirror, mirror_type: mirrorType }),
      });
      const data = await resp.json();
      showToast(data.message, data.ok);
      if (data.ok) {
        refreshMirrors();
      }
    } catch (e) {
      showToast('选择镜像失败: ' + e.message, false);
    }
  };

  window.clearMirrorSelection = async function () {
    try {
      const resp = await fetch(apiUrl('/api/mirrors/select'), {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ mirror: '', mirror_type: 'raw' }),
      });
      const data = await resp.json();
      showToast('已恢复自动选择最优镜像', true);
      refreshMirrors();
    } catch (e) {
      showToast('恢复自动选择失败: ' + e.message, false);
    }
  };

  // ── 配置编辑器 ─────────────────────────
  let currentConfig = null;

  async function refreshConfig() {
    try {
      // 加载配置路径
      const pathResp = await fetch(apiUrl('/api/config/path'));
      const pathData = await pathResp.json();
      document.getElementById('config-path').textContent = '配置文件: ' + pathData.path;

      // 加载配置内容
      const resp = await fetch(apiUrl('/api/config'));
      const data = await resp.json();
      if (!data.ok) {
        showToast(data.message, false);
        return;
      }
      currentConfig = data.config;

      // 填充表单
      fillConfigForm(currentConfig);

      // 加载原始 TOML
      refreshRawConfig();
    } catch (e) {
      showToast('加载配置失败: ' + e.message, false);
    }
  }

  function fillConfigForm(config) {
    if (config.napcat) {
      setVal('cfg-event-source', config.napcat.event_source);
      setVal('cfg-ws-client-host', config.napcat.ws_client_host);
      setVal('cfg-ws-client-port', config.napcat.ws_client_port);
      setVal('cfg-ws-server-host', config.napcat.ws_server_host);
      setVal('cfg-ws-server-port', config.napcat.ws_server_port);
      setVal('cfg-timeout', config.napcat.timeout_seconds);
      setVal('cfg-napcat-token', config.napcat.token);
    }
    if (config.logging) {
      setVal('cfg-log-level', config.logging.level);
      setVal('cfg-log-dir', config.logging.dir);
      setVal('cfg-log-max-bytes', config.logging.max_bytes);
    }
    if (config.plugins) {
      setCheck('cfg-plugins-enabled', config.plugins.enabled);
      setVal('cfg-plugin-dir', config.plugins.plugin_dir);
      setCheck('cfg-auto-load', config.plugins.auto_load);
    }
    if (config.webui) {
      setCheck('cfg-webui-enabled', config.webui.enabled);
      setVal('cfg-webui-host', config.webui.host);
      setVal('cfg-webui-port', config.webui.port);
      setVal('cfg-webui-token', config.webui.token);
    }
  }

  function setVal(id, val) {
    const el = document.getElementById(id);
    if (el && val !== undefined && val !== null) el.value = val;
  }

  function setCheck(id, val) {
    const el = document.getElementById(id);
    if (el) el.checked = !!val;
  }

  function getVal(id) {
    const el = document.getElementById(id);
    return el ? el.value : '';
  }

  function getCheck(id) {
    const el = document.getElementById(id);
    return el ? el.checked : false;
  }

  window.saveConfig = async function () {
    const config = {
      napcat: {
        event_source: getVal('cfg-event-source'),
        ws_client_host: getVal('cfg-ws-client-host'),
        ws_client_port: parseInt(getVal('cfg-ws-client-port'), 10) || 0,
        ws_server_host: getVal('cfg-ws-server-host'),
        ws_server_port: parseInt(getVal('cfg-ws-server-port'), 10) || 0,
        timeout_seconds: parseInt(getVal('cfg-timeout'), 10) || 10,
        token: getVal('cfg-napcat-token'),
      },
      logging: {
        level: getVal('cfg-log-level'),
        dir: getVal('cfg-log-dir') || 'logs',
        max_bytes: Number.isNaN(parseInt(getVal('cfg-log-max-bytes'), 10))
          ? 33554432
          : parseInt(getVal('cfg-log-max-bytes'), 10),
      },
      plugins: {
        enabled: getCheck('cfg-plugins-enabled'),
        plugin_dir: getVal('cfg-plugin-dir'),
        auto_load: getCheck('cfg-auto-load'),
      },
      webui: {
        enabled: getCheck('cfg-webui-enabled'),
        host: getVal('cfg-webui-host'),
        port: parseInt(getVal('cfg-webui-port'), 10) || 27080,
        token: getVal('cfg-webui-token'),
      },
    };

    try {
      const resp = await fetch(apiUrl('/api/config'), {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(config),
      });
      const data = await resp.json();
      showToast(data.message, data.ok);
    } catch (e) {
      showToast('保存配置失败: ' + e.message, false);
    }
  };

  window.resetConfig = function () {
    if (currentConfig) {
      fillConfigForm(currentConfig);
      showToast('已重置为上次加载的配置', true);
    }
  };

  async function refreshRawConfig() {
    try {
      const resp = await fetch(apiUrl('/api/config/raw'));
      const data = await resp.json();
      if (data.ok) {
        document.getElementById('config-raw').value = data.content;
      }
    } catch (e) {
      console.error('加载原始配置失败:', e);
    }
  }

  window.saveRawConfig = async function () {
    const content = document.getElementById('config-raw').value;
    try {
      const resp = await fetch(apiUrl('/api/config/raw'), {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ content }),
      });
      const data = await resp.json();
      showToast(data.message, data.ok);
    } catch (e) {
      showToast('保存配置失败: ' + e.message, false);
    }
  };

})();
