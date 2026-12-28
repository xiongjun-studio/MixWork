import { spawn } from 'node:child_process';
import { constants } from 'node:fs';
import { access, mkdtemp, readFile, rm, stat } from 'node:fs/promises';
import { homedir, tmpdir } from 'node:os';
import { basename, delimiter, isAbsolute, join, resolve } from 'node:path';

const builtins = [
  {
    id: 'codex', label: 'Codex CLI', command: 'codex',
    args: [
      '--no-daemon', '-a', 'never', 'exec', '--ignore-user-config',
      '--skip-git-repo-check', '--ephemeral', '--sandbox', 'read-only', '--json',
      '-c', 'web_search="disabled"', '-c', 'agents.enabled=false',
      '-c', 'project_doc_max_bytes=0',
      ...['apps', 'plugins', 'hooks', 'shell_tool', 'computer_use', 'browser_use',
        'image_generation', 'memories'].flatMap(key => ['-c', 'features.' + key + '=false']),
      '-'
    ]
  },
  {
    id: 'claude', label: 'Claude Code', command: 'claude',
    args: [
      '-p', '--safe-mode', '--restricted', '--strict-mcp-config', '--no-chrome',
      '--tools', '', '--permission-mode', 'dontAsk', '--permission-prompts', 'none',
      '--disable-slash-commands', '--no-session-persistence', '--output-format', 'stream-json',
      '--verbose'
    ]
  }
];

// Only the operator supplies executable paths and arguments. Browser input selects an ID.
async function customProviders(path) {
  const file = await stat(path);
  if (!file.isFile() || file.size > 65536) throw new Error();
  const bytes = await readFile(path);
  if (bytes.length > 65536) throw new Error();
  const rows = JSON.parse(new TextDecoder('utf-8', {fatal:true}).decode(bytes));
  if (!Array.isArray(rows) || rows.length > 32) throw new Error();
  const ids = new Set(['codex', 'claude', 'demo', 'preview', 'providers-file']);
  const names = new Set(['codex cli', 'claude code', '本地演示']);
  const fields = new Set(['id', 'label', 'command', 'args', 'enabled', 'structured', 'protocol', 'timeoutSeconds']);
  const clean = s => typeof s === 'string' && s.trim() && !/[\x00-\x1f\x7f-\x9f\u2028-\u202e\u2066-\u2069]/.test(s);
  const secret = /(?:^|[\s_-])(?:api[-_]?key|(?:access[-_]?|auth[-_]?)?token|password|secret|authorization)(?:$|[:=\s])|(?:^|[=\s])(?:sk-[a-z0-9]{8}|bearer\s)|:\/\/[^/ ]+:[^/ ]+@/i;
  return rows.map(row => {
    const {id,label,command,args=[],protocol='text',structured=true,enabled=true,timeoutSeconds} = row;
    if (Object.keys(row).some(k => !fields.has(k)) ||
        typeof id !== 'string' || !/^[a-z][a-z0-9_-]{0,39}$/.test(id) || ids.has(id) ||
        !clean(label) || label.trim() !== label || label.length > 64 || names.has(label.toLowerCase()) ||
        !clean(command) || !isAbsolute(command) || Buffer.byteLength(command)>4096 ||
        (process.platform === 'win32' && !/\.exe$/i.test(command)) ||
        !['text','mixwork.provider/v1'].includes(protocol) ||
        typeof structured !== 'boolean' || typeof enabled !== 'boolean' ||
        (timeoutSeconds !== undefined && (!Number.isInteger(timeoutSeconds) || timeoutSeconds<1 || timeoutSeconds>900)) ||
        !Array.isArray(args) || args.length>32 || args.some(arg => !clean(arg) || Buffer.byteLength(arg)>2048 || secret.test(arg))) {
      throw new Error();
    }
    ids.add(id);
    names.add(label.toLowerCase());
    return {id,label,command,args,enabled,structured,protocol,timeoutSeconds,fromFile:true};
  });
}

async function registry() {
  const file = process.env.MIXWORK_PROVIDERS_FILE || join(homedir(), '.mixwork', 'providers.json');
  try {
    return [...builtins, ...await customProviders(file)];
  } catch (err) {
    if (!process.env.MIXWORK_PROVIDERS_FILE && err.code === 'ENOENT') return builtins;
    return [...builtins, {id:'providers-file', label:'服务配置文件', detail:'配置不可读或格式不正确'}];
  }
}

function searchPath() {
  return (process.env.PATH || '').split(delimiter).filter(isAbsolute);
}

async function executable(command) {
  if (!command) return;
  const candidates = isAbsolute(command) ? [command] : searchPath().map(dir => join(dir, command));
  for (const path of candidates) {
    try {
      if (!(await stat(path)).isFile()) continue;
      await access(path, constants.X_OK);
      return path;
    } catch { /* missing or inaccessible, try the next directory */ }
  }
}

async function missingNodeEntry({ command, args }) {
  if (!command || !/^node(?:\.exe)?$/i.test(basename(command))) return false;
  const script = args?.[0];
  return !script || !isAbsolute(script) || !await stat(script).then(s => s.isFile(), () => false);
}

export async function listProviders() {
  return Promise.all((await registry()).map(async ({id,label,command,args,detail,enabled=true,structured,fromFile,protocol}) => {
    const supported = protocol !== 'mixwork.provider/v1';
    const missing = enabled && supported && await missingNodeEntry({command,args});
    const available = enabled && supported && !missing && Boolean(await executable(command));
    return {id,label,available,enabled,structured,fromFile,detail:detail || (!enabled?'已停用':!supported?'该协议仅桌面版支持':missing?'第一个参数应为已存在的 Node.js 入口脚本绝对路径':
      available?'已检测到命令，登录状态未验证':'未检测到可执行命令')};
  }));
}

// Never relay raw stderr, reasoning, tool arguments or arbitrary event text to the journal.
function errorHint(diagnostic) {
  if (/oauth session expired|token (has )?expired|could not refresh (?:the )?token/i.test(diagnostic)) {
    return '登录会话已过期，无法自动刷新。请在终端重新登录，或检查用户配置中的模型网关认证。';
  }
  if (/unauthorized|not logged in|authenticat(?:e|ion)|invalid api key|login required|\b401\b/i.test(diagnostic)) {
    return '认证失败，请确认 CLI 的登录状态或网关凭据。';
  }
  if (/quota|rate.?limit|credit balance|\b429\b/i.test(diagnostic)) return '请检查可用额度或稍后重试。';
  if (/ECONNREFUSED|ETIMEDOUT|ENOTFOUND|unable to connect|connection error|fetch failed/i.test(diagnostic)) {
    return '无法连接模型服务，请检查网络或模型网关地址。';
  }
  if (/unknown option|unexpected argument|unrecognized arguments/i.test(diagnostic)) {
    return 'CLI 版本可能不支持当前只读参数，请检查版本。';
  }
  return '请检查 CLI 的登录、版本与网络连接。';
}

// --restricted ignores even the user's model gateway. Let Claude load just its
// own user settings by path, without copying tokens into arguments or events.
async function commandArgs(spec) {
  if (spec.id !== 'claude') return spec.args;
  const effort = process.env.MIXWORK_CLAUDE_EFFORT;
  if (effort && !['low', 'medium', 'high', 'xhigh', 'max'].includes(effort)) {
    throw new Error('MIXWORK_CLAUDE_EFFORT 设置无效。');
  }
  const args = effort ? [...spec.args, '--effort', effort] : spec.args;
  const dir = process.env.CLAUDE_CONFIG_DIR || join(homedir(), '.claude');
  const file = resolve(dir, 'settings.json');
  try {
    if (!(await stat(file)).isFile()) throw new Error();
    await access(file, constants.R_OK);
  } catch (e) {
    if (e.code === 'ENOENT') return args;
    throw new Error('无法读取 Claude Code 用户设置，请检查 settings.json 的路径和读取权限。');
  }
  return [...args, '--settings', file];
}

function cancelled() {
  return new DOMException('调用已取消', 'AbortError');
}

// Never log a full Claude event, endpoint or diagnostic as a model label.
function modelId(value) {
  return typeof value === 'string' && /^(?!sk-)[a-z][a-z0-9._-]{0,63}(?:\[[0-9]{1,3}[km]\])?$/i.test(value)
    ? value : '';
}

export async function runProvider({ provider, prompt, signal, onEvent = () => {} }) {
  if (signal?.aborted) throw cancelled();
  if (typeof prompt !== 'string' || !prompt.trim()) throw new Error('缺少模型输入。');
  const spec = (await registry()).find(row => row.id === provider);
  if (spec?.enabled === false || spec?.protocol === 'mixwork.provider/v1') throw new Error('服务已停用或需要桌面版。');
  if (spec && await missingNodeEntry(spec)) throw new Error('请在第一个参数填写已存在的 Node.js 入口脚本绝对路径。');
  const binary = await executable(spec?.command);
  if (!binary) throw new Error('未找到所选 CLI，请检查安装及服务进程的 PATH。');
  const args = await commandArgs(spec);
  const timeout = spec.timeoutSeconds ? spec.timeoutSeconds * 1000 : Number(process.env.MIXWORK_CLI_TIMEOUT_MS);
  const timeoutMs = Number.isSafeInteger(timeout) && timeout > 0 ? Math.min(timeout, 900000) : 120000;
  const cwd = await mkdtemp(join(tmpdir(), 'mixwork-cli-'));
  try {
    if (signal?.aborted) throw cancelled();
    return await execute({ spec: { ...spec, args }, binary, prompt, signal, onEvent, timeoutMs, cwd });
  } finally {
    await rm(cwd, { recursive: true, force: true });
  }
}

function execute({ spec, binary, prompt, signal, onEvent, timeoutMs, cwd }) {
  const { id, label, args } = spec;
  const jsonLines = id === 'claude' || id === 'codex';
  const groups = process.platform !== 'win32';
  const env = { PATH: searchPath().join(delimiter), TMPDIR: cwd, NO_COLOR: '1' };
  // Let the installed CLI use its own local login. Do not copy the service environment.
  for (const key of ['HOME', 'USER', 'LANG', 'LC_ALL', 'CODEX_HOME', 'CLAUDE_CONFIG_DIR']) {
    if (process.env[key]) env[key] = process.env[key];
  }

  return new Promise((resolve, reject) => {
    let output = '', pending = '', diagnostic = '', size = 0;
    let failure, modelError = false, replyModel = '';
    const started = performance.now();
    const emit = (title, detail) => onEvent({ kind: 'cli', title, detail });
    emit('准备调用 ' + label, jsonLines ? '临时工作目录 · 只读分析' : '第三方命令 · 标准输入输出');
    if (signal?.aborted) return reject(cancelled());
    const child = spawn(binary, args, { cwd, env, detached: groups, shell: false, stdio: 'pipe' });

    function stop(reason) {
      if (failure) return;
      failure = reason;
      if (child.pid) {
        try {
          if (groups) process.kill(-child.pid, 'SIGKILL');
          else child.kill('SIGKILL');
        } catch { /* already exited */ }
      }
    }
    const abort = () => stop(cancelled());
    signal?.addEventListener('abort', abort, { once: true });
    const timer = setTimeout(() => stop(new Error('CLI 响应超时，已停止本次调用。')), timeoutMs);
    child.once('error', () => stop(new Error('CLI 启动失败，请检查可执行文件。')));
    child.stdin.on('error', err => {
      if (err.code !== 'EPIPE') stop(new Error('无法写入 CLI 输入。'));
    });

    function consume(line) {
      if (!line.trim() || failure) return;
      let event;
      try { event = JSON.parse(line); }
      catch { throw new Error('CLI 事件格式异常，请检查版本。'); }
      const { type, item, message } = event ?? {};
      const toolCall = /^(command_execution|file_change|mcp_tool_call|web_search|collab_tool_call|dynamic_tool_call)$/.test(item?.type)
        || (type === 'assistant' && Array.isArray(message?.content) &&
            message.content.some(block => ['tool_use', 'server_tool_use'].includes(block?.type)));
      if (toolCall) {
        emit('检测到意外工具调用', '已终止只读分析，请检查 CLI 配置。');
        throw new Error('CLI 请求了分析范围外的工具，本轮已终止。');
      }
      if (id === 'codex') {
        if (type === 'turn.started') emit('开始分析', label + ' 已开始处理输入');
        if (type === 'item.completed' && item?.type === 'agent_message') output = item.text;
        if (type === 'turn.failed') modelError = true;
        if (type === 'error' || type === 'turn.failed') diagnostic = line;
      } else {
        if (type === 'system' && event.subtype === 'init') {
          const model = modelId(event.model);
          emit('开始分析', label + ' 已建立临时会话' + (model ? ' · 会话模型 ' + model : ''));
        }
        if (type === 'assistant' && Array.isArray(message?.content) &&
            message.content.some(b => b?.type === 'text' && typeof b.text === 'string' && b.text.trim())) {
          replyModel = modelId(message.model);
        }
        if (type === 'result') {
          modelError = Boolean(event.is_error || event.subtype && event.subtype !== 'success');
          if (modelError) {
            // Match only the error fields. Session IDs and token counts can look like HTTP codes.
            diagnostic = [event.api_error_status, event.result, event.errors, diagnostic]
              .filter(Boolean).join(' ').slice(0, 8192);
          }
          else output = event.result;
        }
      }
    }

    for (const pipe of [child.stdout, child.stderr]) {
      pipe.setEncoding('utf8');
      pipe.on('error', () => stop(new Error('CLI 输出中断。')));
      pipe.on('data', chunk => {
        if (failure) return;
        size += Buffer.byteLength(chunk);
        if (size > 2 * 1024 * 1024) return stop(new Error('CLI 输出超过 2 MiB，已停止本次调用。'));
        if (pipe === child.stderr) {
          diagnostic = (diagnostic + chunk).slice(-4096);
          return;
        }
        try {
          if (!jsonLines) {
            if (!output) emit('收到输出', label + ' 已开始返回内容');
            output += chunk;
          } else {
            const lines = (pending + chunk).split('\n');
            pending = lines.pop();
            for (const line of lines) consume(line);
          }
        } catch (err) { stop(err); }
      });
    }
    child.once('close', code => {
      clearTimeout(timer);
      signal?.removeEventListener('abort', abort);
      try {
        if (failure) throw failure;
        consume(pending);
        if (code !== 0 || modelError) throw new Error(label + ' 调用失败。' + errorHint(diagnostic));
        if (typeof output !== 'string' || !output.trim()) throw new Error(label + ' 没有返回最终答复。');
        const model = replyModel ? ' · 回复模型 ' + replyModel : '';
        emit('已接收模型答复', label + model + ' · ' + Buffer.byteLength(output) + ' 字节 · 耗时 ' +
            Math.floor(performance.now() - started) + ' 毫秒');
        resolve(output);
      } catch (err) { reject(err); }
    });
    child.stdin.end(prompt);
  });
}
