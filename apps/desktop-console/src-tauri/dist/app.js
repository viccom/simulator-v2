(function () {
  'use strict';

  var invoke = window.__TAURI__.core.invoke;
  var $ = function (id) { return document.getElementById(id); };
  var snapshot = null;
  var status = [];
  var timer = null;
  var autoStarted = false;
  var autoOpened = false;
  var lastReady = false;

  function showError(message) {
    var box = $('error');
    box.textContent = message;
    box.hidden = false;
  }

  function clearError() {
    var box = $('error');
    box.hidden = true;
    box.textContent = '';
  }

  function fmtElapsed(since) {
    if (!since) return 0;
    return Math.max(0, Math.floor(Date.now() / 1000) - since);
  }

  function renderServices() {
    var host = $('services');
    host.innerHTML = '';
    status.forEach(function (item) {
      var row = document.createElement('div');
      row.className = 'row';
      var dot = document.createElement('span');
      dot.className = 'dot ' + (item.alive ? (item.healthy ? 'up' : 'down') : '');
      var name = document.createElement('span');
      name.className = 'name';
      name.textContent = item.name;
      var meta = document.createElement('span');
      meta.className = 'meta';
      meta.textContent = item.alive ? (item.healthy ? '运行中 · 健康' : '运行中 · 健康检查未通过') : '未运行';
      if (item.alive && !item.healthy && item.health) meta.textContent += '（' + item.health + '）';
      var pid = document.createElement('span');
      pid.className = 'pid';
      pid.textContent = item.pid ? 'PID ' + item.pid : '—';
      row.appendChild(dot);
      row.appendChild(name);
      row.appendChild(meta);
      row.appendChild(pid);
      host.appendChild(row);
    });
  }

  function readyMap() {
    var map = {};
    status.forEach(function (item) { map[item.id] = item.alive && item.healthy; });
    return map;
  }

  function defaultEntry() {
    if (!snapshot) return null;
    for (var i = 0; i < snapshot.web_entries.length; i += 1) {
      if (snapshot.web_entries[i].default) return snapshot.web_entries[i];
    }
    return snapshot.web_entries.length ? snapshot.web_entries[0] : null;
  }

  function openEntry(entry) {
    invoke('open_web_entry', { id: entry.id }).catch(function (error) {
      showError(String(error));
    });
  }

  function renderEntries() {
    var host = $('entries');
    host.innerHTML = '';
    if (!snapshot) return;
    var ready = readyMap();
    snapshot.web_entries.forEach(function (entry) {
      var button = document.createElement('button');
      var ok = !entry.service || ready[entry.service];
      button.disabled = !ok;
      button.textContent = entry.title + (entry.default ? ' ★' : '');
      button.title = entry.url + (ok ? '' : '（服务未就绪）');
      button.onclick = function () { openEntry(entry); };
      host.appendChild(button);
    });
    // auto_open: as soon as the default entry is usable, open it exactly once.
    var entry = defaultEntry();
    var entryReady = entry && (!entry.service || ready[entry.service]);
    if (snapshot.auto_open && !autoOpened && entryReady) {
      autoOpened = true;
      openEntry(entry);
    }
  }

  function renderTask(task) {
    var panel = $('progress');
    if (task.running) {
      panel.hidden = false;
      $('pstep').textContent =
        (task.kind === 'stop' ? '停止中' : '启动中 · ' + task.step) +
        '，本步已 ' + fmtElapsed(task.step_since) + ' 秒';
      $('pmsg').textContent = task.message;
      $('pmsg').className = 'pmsg';
      $('stop').disabled = true;
      $('start').disabled = true;
      // Early unlock: the first ready service means its web entry is already
      // usable, so refresh the service table instead of waiting for the task.
      if (task.ready && !lastReady) {
        refreshStatus();
      }
      lastReady = task.ready;
      return;
    }
    lastReady = false;
    $('start').disabled = false;
    $('stop').disabled = false;
    if (task.outcome) {
      panel.hidden = false;
      $('pstep').textContent =
        task.outcome === 'ok' ? (task.kind === 'stop' ? '已停止' : '已就绪') : '失败';
      $('pmsg').textContent = task.message;
      $('pmsg').className = task.outcome === 'ok' ? 'pmsg' : 'pmsg err';
    }
  }

  function refreshStatus() {
    invoke('services_status').then(function (items) {
      status = items || [];
      renderServices();
      renderEntries();
    }).catch(function (error) {
      showError(String(error));
    });
  }

  function poll() {
    if (timer) return;
    timer = setInterval(function () {
      invoke('task_state_cmd').then(function (task) {
        renderTask(task);
        if (!task.running) {
          clearInterval(timer);
          timer = null;
          refreshStatus();
        }
      }).catch(function (error) {
        showError(String(error));
      });
    }, 900);
  }

  function begin(kind) {
    clearError();
    $('progress').hidden = false;
    $('pstep').textContent = kind === 'stop' ? '停止中' : '启动中';
    $('pmsg').className = 'pmsg';
    $('pmsg').textContent = '';
    invoke(kind, { ids: null }).then(poll).catch(function (error) {
      $('pstep').textContent = '失败';
      $('pmsg').className = 'pmsg err';
      $('pmsg').textContent = String(error);
    });
  }

  $('start').onclick = function () { begin('start'); };
  $('stop').onclick = function () { begin('stop'); };
  $('refresh').onclick = refreshStatus;

  invoke('snapshot').then(function (data) {
    snapshot = data;
    $('title').textContent = data.title || '桌面控制台';
    $('sub').textContent = '配置：' + data.config_path;
    $('close-note').textContent = data.close_behavior === 'stop'
      ? '关闭本窗口会停止全部后台服务。'
      : '关闭本窗口不会停止服务；停止请点「停止全部」。';
    renderEntries();
    if (data.auto_start && !autoStarted) {
      autoStarted = true;
      begin('start');
    }
    refreshStatus();
    setInterval(function () { if (!timer) refreshStatus(); }, 5000);
  }).catch(function (error) {
    showError(String(error));
    $('sub').textContent = '无法读取配置';
  });
})();
