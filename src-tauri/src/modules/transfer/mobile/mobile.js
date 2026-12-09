'use strict';

const CHUNK = 8 * 1024 * 1024;
const status = document.querySelector('#status');
const pairCode = document.querySelector('#pair-code');
const workspace = document.querySelector('#workspace');
const fileInput = document.querySelector('#upload');
const uploadList = document.querySelector('#uploads');
const downloadList = document.querySelector('#downloads');
const downloadsEmpty = document.querySelector('#downloads-empty');
let connected = false;
let downloadSignature = '';
const uploadJobs = [];
let draining = false;

class HttpError extends Error {
  constructor(status, text) {
    super(text);
    this.status = status;
  }
}

async function request(path, options = {}) {
  const response = await fetch(path, { ...options, cache: 'no-store' });
  if (!response.ok) {
    throw new HttpError(response.status, await response.text() || '请求失败');
  }
  return response.status === 204 ? undefined : response.json();
}

function json(method, value) {
  return { method, headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(value) };
}

function bytes(size) {
  const [divisor, unit] = [[1024 ** 3, 'GiB'], [1024 ** 2, 'MiB'], [1024, 'KiB'], [1, 'B']]
    .find(([minimum]) => size >= minimum) ?? [1, 'B'];
  return new Intl.NumberFormat('zh-CN', { maximumFractionDigits: 1 }).format(size / divisor) + ' ' + unit;
}

function element(tag, value, className) {
  const node = document.createElement(tag);
  if (value) node.textContent = value;
  if (className) node.className = className;
  return node;
}

function workerRequest(worker, message) {
  return new Promise((resolve, reject) => {
    worker.onmessage = ({ data }) => data.error ? reject(new Error(data.error)) : resolve(data);
    worker.onerror = () => reject(new Error('当前 Safari 无法开启文件校验'));
    worker.postMessage(message);
  });
}

async function hashFile(file) {
  const worker = new Worker('/hash-worker.js');
  try {
    for (let offset = 0; offset < file.size; offset += CHUNK) {
      await workerRequest(worker, { blob: file.slice(offset, offset + CHUNK) });
    }
    return (await workerRequest(worker, { final: true })).digest;
  } finally {
    worker.terminate();
  }
}

function renderDownloads(transfers) {
  const files = transfers.filter((item) => item.direction === 'download');
  const signature = JSON.stringify(files.map(({ id, name, size, sha256 }) => [id, name, size, sha256]));
  if (signature === downloadSignature) return;
  downloadSignature = signature;
  downloadsEmpty.hidden = files.length > 0;
  downloadList.replaceChildren(...files.map((file) => {
    const item = element('li');
    const link = element('a', '下载', 'download');
    link.href = '/download/' + encodeURIComponent(file.id);
    link.download = file.name;
    const details = element('details');
    const verify = element('label', '选择已下载文件校验', 'verify');
    const picker = element('input');
    picker.type = 'file';
    const result = element('span', '', 'info');
    result.setAttribute('role', 'status');
    picker.addEventListener('change', async () => {
      const selected = picker.files[0];
      if (!selected) return;
      picker.disabled = true;
      result.textContent = '正在计算 SHA-256…';
      try {
        result.textContent = selected.size === file.size && await hashFile(selected) === file.sha256
          ? '校验通过，文件字节一致。'
          : '校验未通过，请确认选中的是本次下载的文件。';
      } catch (error) {
        result.textContent = error.message;
      } finally {
        picker.disabled = false;
        picker.value = '';
      }
    });
    verify.append(picker);
    details.append(element('summary', '查看 SHA-256 和校验'), element('code', file.sha256),
      element('p', '在「文件」里找到已下载的文件，选回网页即可校验。'), verify, result);
    item.append(element('strong', file.name, 'name'), element('span', bytes(file.size), 'info'), link, details);
    return item;
  }));
}

function updateJob(job, description) {
  job.message.textContent = description;
  job.progress.value = job.offset;
  job.retry.hidden = !job.paused;
  job.cancel.hidden = job.done;
}

function disposeWorker(job) {
  job.worker?.terminate();
  job.worker = null;
}

function addUpload(file) {
  const item = element('li');
  const progress = element('progress');
  progress.max = Math.max(1, file.size);
  progress.value = 0;
  progress.setAttribute('aria-label', '上传进度');
  const message = element('span', '', 'info');
  message.setAttribute('role', 'status');
  const retry = element('button', '继续上传');
  const cancel = element('button', '取消');
  const controls = element('div', '', 'actions');
  const job = {
    file, progress, message, retry, cancel,
    id: null, worker: null, digest: null, hashedUntil: 0, offset: 0,
    done: false, paused: false, cancelled: false, request: null,
  };
  controls.append(retry, cancel);
  item.append(element('strong', file.name, 'name'), message, progress, controls);
  uploadList.prepend(item);
  retry.addEventListener('click', () => {
    job.paused = false;
    updateJob(job, '等待继续');
    void drain();
  });
  cancel.addEventListener('click', async () => {
    job.cancelled = true;
    job.done = true;
    job.paused = false;
    job.request?.abort();
    if (job.id) {
      try {
        await request('/api/uploads/' + job.id, { method: 'DELETE' });
      } catch {
        updateJob(job, '已停止发送，电脑将在会话结束时清理未完成文件。');
        return;
      }
    }
    updateJob(job, '已取消');
  });
  uploadJobs.push(job);
  updateJob(job, '等待上传 · ' + bytes(file.size));
}

async function uploadRequest(job, path, options) {
  // 网络中断或响应丢失时重发同一块，服务器返回已经写入的位置。
  for (let attempt = 0; ; attempt += 1) {
    if (job.cancelled) throw new Error('已取消');
    const controller = new AbortController();
    job.request = controller;
    const timeout = setTimeout(() => controller.abort(), 65000);
    try {
      return await request(path, { ...options, signal: controller.signal });
    } catch (error) {
      const retryable = !(error instanceof HttpError) || [408, 502, 503, 504].includes(error.status);
      if (!retryable || attempt >= 2 || job.cancelled) throw error;
      await new Promise((resolve) => setTimeout(resolve, 750 * (attempt + 1)));
    } finally {
      clearTimeout(timeout);
      job.request = null;
    }
  }
}

async function send(job) {
  if (!job.id) {
    // 创建请求刻意不自动重发，避免响应丢失时留下第二个同名任务。
    const result = await request('/api/uploads', json('POST', { name: job.file.name, size: job.file.size }));
    job.id = result.id;
  }
  if (job.cancelled) {
    await request('/api/uploads/' + job.id, { method: 'DELETE' });
    return;
  }
  if (!job.worker && !job.digest) job.worker = new Worker('/hash-worker.js');
  const path = '/api/uploads/' + job.id;
  while (job.offset < job.file.size && !job.cancelled) {
    const end = Math.min(job.offset + CHUNK, job.file.size);
    const blob = job.file.slice(job.offset, end);
    const hash = job.hashedUntil < end
      ? workerRequest(job.worker, { blob }).then(() => { job.hashedUntil = end; })
      : Promise.resolve();
    const upload = uploadRequest(job, path + '/chunks?offset=' + job.offset, { method: 'PUT', body: blob });
    const [hashResult, uploaded] = await Promise.allSettled([hash, upload]);
    if (hashResult.status === 'rejected') throw new HttpError(422, '无法校验本地文件');
    if (uploaded.status === 'rejected') throw uploaded.reason;
    job.offset = uploaded.value.offset;
    if (!job.cancelled) updateJob(job, bytes(job.offset) + ' / ' + bytes(job.file.size));
  }
  if (job.cancelled) return;
  if (!job.digest) {
    job.digest = (await workerRequest(job.worker, { final: true })).digest;
    disposeWorker(job);
  }
  updateJob(job, '电脑正在校验并保存…');
  const result = await uploadRequest(job, path, json('POST', { sha256: job.digest }));
  if (job.cancelled) return;
  job.done = true;
  updateJob(job, '已保存 · SHA-256 一致' + (result.name === job.file.name ? '' : ' · ' + result.name));
}

async function drain() {
  if (draining || !connected) return;
  draining = true;
  try {
    for (const job of uploadJobs) {
      if (job.done || job.paused) continue;
      try {
        await send(job);
      } catch (error) {
        if (job.cancelled) continue;
        const recoverable = !(error instanceof HttpError) || [408, 502, 503, 504].includes(error.status);
        job.paused = recoverable;
        job.done = !recoverable;
        if (!recoverable && job.id && error.status === 422) {
          await request('/api/uploads/' + job.id, { method: 'DELETE' }).catch(() => {});
        }
        updateJob(job, recoverable ? '连接中断，可在同一页面继续。' : error.message);
      } finally {
        if (job.done) disposeWorker(job);
      }
    }
  } finally {
    draining = false;
  }
}

fileInput.addEventListener('change', () => {
  for (const file of fileInput.files) addUpload(file);
  fileInput.value = '';
  void drain();
});

async function poll() {
  try {
    const state = await request('/api/state');
    connected = state.phase === 'connected';
    status.dataset.connected = String(connected);
    workspace.hidden = !connected;
    pairCode.hidden = !state.code;
    pairCode.value = state.code || '';
    status.textContent = connected ? '已连接电脑' : state.code
      ? '请核对下方数字，并在 LiteKit 上允许连接。'
      : '请扫描电脑上的有效二维码。';
    if (connected) {
      renderDownloads(state.transfers);
      void drain();
    }
  } catch {
    connected = false;
    status.dataset.connected = 'false';
    status.textContent = '暂时无法访问电脑，请检查连接和 LiteKit 互传窗口。';
  } finally {
    setTimeout(poll, 1200);
  }
}

async function connect() {
  const token = location.hash.slice(1);
  if (token) {
    try {
      await request('/api/pair', json('POST', { token }));
      history.replaceState(null, '', '/');
    } catch (error) {
      status.textContent = error.message || '配对失败，请重新扫码。';
      return;
    }
  }
  await poll();
}

void connect();
