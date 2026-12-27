// Offline protocol fixture. Never send task data to external services.
import { isDeepStrictEqual } from 'node:util';

const answer = {
  title: '自研 CLI 离线演示',
  summary: 'MixWork 已将请求交给本地示例程序。',
  body: '示例程序已读到这次请求。此答复为固定内容，未调用模型，也未核实任何业务事实。',
  question: '',
  options: [],
};

function reply({ schema, type, stage, prompt }) {
  if (schema !== 'mixwork.provider/v1' || type !== 'request' ||
      typeof prompt !== 'string' || !prompt.trim()) return;

  switch (stage) {
    case 'probe':
      return { ok: true };
    case 'chat':
      return answer;
    case 'plan':
      return {
        reason: '离线演示仅验证调用流程，无需安排成员。',
        members: [],
        answer,
        issue: '验证本地 CLI 能否接收请求并返回结构化答复',
        criterion: '示例答复应说明未调用模型及未核实业务事实',
      };
    case 'review': {
      // Only recognise our own fixture, never approve real work.
      const { candidate, proofOptions } = JSON.parse(prompt.trimEnd().split('\n').at(-1));
      const accept = isDeepStrictEqual(candidate, answer) &&
        (proofOptions === undefined || proofOptions?.P1 === answer.body);
      return {
        accept,
        reason: accept ? '答复与离线示例一致，仅验证调用流程。' : '离线示例无法复核其他答复。',
        useful: [],
        next: '',
        skillProposal: null,
        ...(accept && proofOptions ? { outcome: 'wait', proofId: 'P1' } : {}),
      };
    }
  }
}

function send(event) {
  process.stdout.write(JSON.stringify(event) + '\n');
}

try {
  let input = '';
  process.stdin.setEncoding('utf8');
  for await (const chunk of process.stdin) input += chunk;
  const output = reply(JSON.parse(input));
  if (!output) throw new Error();
  send({ type: 'progress', percent: 50 });
  send({ type: 'result', output, model: 'offline-demo' });
} catch {
  send({ type: 'error', code: 'invalid' });
  process.exitCode = 1;
}
