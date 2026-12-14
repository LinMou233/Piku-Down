(function () {
  'use strict';

  const ended = new Set(['completed', 'failed', 'cancelled', 'skipped']);
  const labels = {
    queued: '排队中',
    parsing: '解析中',
    downloading: '下载中',
    merging: '合并中',
    completed: '已完成',
    cancelled: '已取消',
    failed: '失败',
    skipped: '已跳过',
  };

  function createBatchModel() {
    const tasks = new Map();
    const counts = Object.fromEntries(Object.keys(labels).map((key) => [key, 0]));
    let progressSum = 0;

    // 每次只撤回同一任务的旧贡献。结束的任务（含跳过或取消）都已处理完毕。
    function account(task, direction) {
      counts[task.state] += direction;
      progressSum += direction * (ended.has(task.state) ? 100 : task.progress || 0);
    }
    function update(task) {
      if (task.source !== 'batch') return false;
      const previous = tasks.get(task.taskId);
      if (previous && previous.revision >= task.revision) return false;
      if (previous) account(previous, -1);
      tasks.set(task.taskId, task);
      account(task, 1);
      return true;
    }
    function remove(id) {
      const previous = tasks.get(id);
      if (!previous) return;
      account(previous, -1);
      tasks.delete(id);
      if (!tasks.size) progressSum = 0;
    }
    function summary() {
      const { completed, failed, cancelled, skipped } = counts;
      const total = tasks.size;
      const pending = total - completed - failed - cancelled - skipped;
      const progress = total === 0 ? 0 : pending === 0 ? 100 : progressSum / total;
      return { total, completed, failed, cancelled, skipped, pending, progress };
    }
    return {
      tasks,
      update,
      remove,
      summary,
      get active() {
        return counts.parsing + counts.downloading + counts.merging;
      },
      get started() {
        return tasks.size !== counts.queued;
      },
    };
  }

  function detailText(task) {
    if (ended.has(task.state)) return task.label;
    const speed =
      task.speed >= 1048576
        ? (task.speed / 1048576).toFixed(1) + 'MB/s'
        : (task.speed / 1024).toFixed(1) + 'KB/s';
    const amount = task.total
      ? (task.progress || 0).toFixed(1) + '%'
      : task.received
        ? '已下载' + (task.received / 1048576).toFixed(1) + ' MB'
        : '';
    return [task.label, amount, task.speed > 0 ? speed : ''].filter(Boolean).join(' · ');
  }

  function additionText(result) {
    const summaries = [`已加入 ${result.added.length} 项`];
    if (result.resubmitted?.length) summaries.push(`重新加入 ${result.resubmitted.length} 项`);
    if (result.duplicates.length) summaries.push(`跳过重复 ${result.duplicates.length} 项`);
    const invalid = result.invalid.map((item) => `第 ${item.line} 行：${item.error}`);
    return [summaries.join(' · '), ...invalid].join('\n');
  }

  function createBatchView(document, api, events, getFolder, setFolder, onSaved = () => {}) {
    const $ = (id) => document.getElementById(id);
    const model = createBatchModel();
    const rows = new Map();
    const actions = new Set();
    let paused = true,
      concurrency = 1,
      controlRevision = -1;
    const input = $('batchInput');
    const list = $('batchList');
    const bar = $('batchProgress');
    const message = (text) => {
      $('batchMessage').textContent = text;
    };
    const fail = (error) => message(error.message);

    function element(tag, className, text) {
      const node = document.createElement(tag);
      if (className) node.className = className;
      if (text) node.textContent = text;
      return node;
    }

    function makeRow(id) {
      const item = element('article', 'batch-task glass');
      const title = element('h3');
      const meta = element('p', 'hint');
      const progress = element('progress');
      progress.max = 100;
      progress.setAttribute('aria-label', '任务进度');
      const detail = element('p', 'hint');
      const output = element('p', 'batch-output');
      const buttons = element('div', 'batch-actions');
      const cancel = element('button', '', '取消任务');
      const reveal = element('button', '', '打开文件位置');
      const errors = element('details');
      const summary = element('summary');
      const text = element('pre');
      errors.append(summary, text);
      buttons.append(cancel, reveal);
      item.append(title, meta, progress, detail, output, buttons, errors);
      list.append(item);

      const nodes = {
        item,
        title,
        meta,
        progress,
        detail,
        output,
        cancel,
        reveal,
        errors,
        summary,
        text,
      };
      cancel.onclick = async () => {
        if (cancel.disabled) return;
        nodes.cancelling = cancel.disabled = true;
        try {
          await api.cancelAndDelete(id);
        } catch (error) {
          if (model.tasks.has(id)) fail(error);
        } finally {
          nodes.cancelling = false;
          const task = model.tasks.get(id);
          cancel.disabled = !task || ended.has(task.state) || task.label === '正在取消并清理';
        }
      };
      reveal.onclick = async () => {
        const task = model.tasks.get(id);
        if (task?.state !== 'completed' || !task.file) return;
        try {
          await api.reveal(task.file);
        } catch (error) {
          if (model.tasks.has(id)) fail(error);
        }
      };
      rows.set(id, nodes);
      return nodes;
    }

    function updateRow(task) {
      if (!model.update(task)) return false;
      const nodes = rows.get(task.taskId) || makeRow(task.taskId);
      const previous = nodes.task;
      nodes.task = task;
      if (!previous || previous.title !== task.title) {
        nodes.title.textContent = task.title;
        nodes.cancel.setAttribute('aria-label', '取消任务：' + task.title);
        nodes.reveal.setAttribute('aria-label', '打开位置：' + task.title);
      }
      const changed = !previous || previous.state !== task.state;
      if (changed || previous.platform !== task.platform) {
        const platform = { bilibili: 'B站', x: 'X', youtube: 'YouTube' }[task.platform] || '视频';
        nodes.meta.textContent = platform + ' · ' + labels[task.state];
        nodes.cancel.hidden = ended.has(task.state);
        nodes.summary.textContent = task.state === 'completed' ? '保存提示' : '错误详情';
      }
      if (changed || previous.label !== task.label) {
        nodes.cancel.disabled =
          !!nodes.cancelling || nodes.cancel.hidden || task.label === '正在取消并清理';
      }
      if (changed || previous.file !== task.file) {
        nodes.output.textContent = task.file ? '已保存：' + task.file : '';
        nodes.reveal.hidden = task.state !== 'completed' || !task.file;
      }
      if (changed || previous.error !== task.error) {
        nodes.errors.hidden = !task.error;
        nodes.text.textContent = task.error || '';
      }
      if (task.received && !task.total && !ended.has(task.state)) {
        nodes.progress.removeAttribute('value');
      } else {
        nodes.progress.value = task.progress || 0;
      }
      const detail = detailText(task);
      if (nodes.detail.textContent !== detail) nodes.detail.textContent = detail;
      return true;
    }

    function schedulingText({ total, pending }) {
      if (!total) return '';
      if (!pending) return '本批次已结束';
      if (paused) {
        if (model.active) return '已暂停，进行中的任务会继续';
        return model.started ? '已暂停' : '等待开始';
      }
      const extra = model.active > concurrency ? `，当前 ${model.active} 项继续处理` : '';
      return `同时处理最多 ${concurrency} 项${extra}`;
    }

    function renderControls() {
      const s = model.summary();
      bar.value = s.progress;
      $('batchSummary').textContent =
        `共 ${s.total} 项 · 完成 ${s.completed} · 失败 ${s.failed} · 取消 ${s.cancelled} · 跳过 ${s.skipped}`;
      $('batchScheduling').textContent = schedulingText(s);
      $('batchStart').textContent = model.started ? '继续排程' : '开始队列';
      const changing =
        actions.has('batchStart') || actions.has('batchPause') || actions.has('batchCancelAll');
      $('batchStart').disabled = changing || !paused || !s.pending;
      $('batchPause').disabled = changing || paused || !s.pending;
      $('batchCancelAll').disabled = changing || !s.pending;
      $('batchClear').disabled = actions.has('batchClear') || !!s.pending || !s.total;
    }

    function apply(state, clear = false) {
      // 清空响应可能迟于新一批事件。只移除当时已清掉的行。
      if (clear) {
        const kept = new Set(state.tasks.map((task) => task.taskId));
        for (const [id, task] of model.tasks) {
          if (task.revision > state.revision || kept.has(id)) continue;
          model.remove(id);
          rows.get(id).item.remove();
          rows.delete(id);
        }
      }
      if (state.revision >= controlRevision) {
        controlRevision = state.revision;
        paused = state.paused;
        concurrency = state.concurrency;
        $('batchConcurrency').value = String(concurrency);
        let completed = false;
        for (const task of state.tasks) {
          const previous = model.tasks.get(task.taskId);
          if (updateRow(task) && task.state === 'completed' && previous?.state !== 'completed') {
            completed = true;
          }
        }
        if (completed) onSaved();
      }
      renderControls();
    }

    function bind(id, handler) {
      $(id).onclick = async () => {
        if (actions.has(id)) return;
        actions.add(id);
        $(id).disabled = true;
        renderControls();
        try {
          await handler();
        } catch (error) {
          fail(error);
        } finally {
          actions.delete(id);
          $(id).disabled = false;
          renderControls();
        }
      };
    }

    bind('batchAdd', async () => {
      const submitted = input.value;
      const result = await api.batchAdd(submitted, {
        folder: getFolder(),
        access: $('batchAccess').value,
        maxHeight: Number($('batchQuality').value),
      });
      message(additionText(result));
      if (result.added.length && input.value === submitted) {
        input.value = result.invalid.map((item) => item.input).join('\n');
      }
      if (result.added.some((id) => !model.tasks.has(id))) apply(await api.batchState());
    });
    bind('batchStart', async () => {
      message('');
      apply(await (model.started ? api.batchResume() : api.batchStart()));
    });
    bind('batchPause', async () => apply(await api.batchPause()));
    bind('batchCancelAll', async () => apply(await api.batchCancelAll()));
    bind('batchClear', async () => {
      apply(await api.batchClear(), true);
      message('已清除队列');
    });
    bind('batchFolder', async () => {
      const folder = await api.folder();
      if (folder) setFolder(folder);
    });

    const select = $('batchConcurrency');
    select.onchange = async () => {
      select.disabled = true;
      try {
        apply(await api.batchConcurrency(Number(select.value)));
      } catch (error) {
        fail(error);
        select.value = String(concurrency);
      } finally {
        select.disabled = false;
      }
    };

    events.onState((task) => {
      if (task.source !== 'batch') return;
      const previous = model.tasks.get(task.taskId);
      if (!previous && task.revision <= controlRevision) return;
      if (!updateRow(task)) return;
      if (previous?.state === task.state) bar.value = model.summary().progress;
      else {
        renderControls();
        if (task.state === 'completed') onSaved();
      }
    });
    api
      .batchState()
      .then((state) => apply(state))
      .catch(fail);
    renderControls();
    return { model, apply };
  }

  const api = { createBatchModel, createBatchView };
  if (typeof module === 'object') module.exports = api;
  else window.PikuBatch = api;
})();
