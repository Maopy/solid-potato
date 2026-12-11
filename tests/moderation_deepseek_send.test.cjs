const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

test('main dashboard launches standalone AI Studio window with desktop flag, active room and bearer token', () => {
  const html = fs.readFileSync('assets/moderation/dashboard.html', 'utf8');
  assert.ok(!html.includes('自动生成建议 '), 'inline suggestion bar was moved out of main dashboard');
  const fnMatch = html.match(/function openAiStudioWindow\(roomId\) \{[\s\S]*?\n\}/)[0];
  const opened = [];
  const ctx = {
    URLSearchParams,
    location: { search: '?desktop=1' },
    token: 'secret-token',
    visibleRooms: () => ['douyin-main-123'],
    window: { open: (...args) => opened.push(args) }
  };
  vm.runInNewContext(fnMatch, ctx);
  ctx.openAiStudioWindow();
  assert.equal(opened.length, 1);
  assert.equal(opened[0][0], '/ai?desktop=1&room=douyin-main-123#secret-token');
  assert.equal(opened[0][1], 'live-archive-ai-studio');
});

test('main dashboard pops up only the latest AI suggestion per room with 1-click send and dismiss', async () => {
  const html = fs.readFileSync('assets/moderation/dashboard.html', 'utf8');
  const fnMatch = html.match(/function drawLatestAiDraft\(panel\) \{[\s\S]*?\n\}/)[0];
  const calls = [];
  const makeNode = (tag, text, cls) => ({
    tag, textContent: text || '', className: cls || '', hidden: false, disabled: false, children: [],
    append(...nodes) { this.children.push(...nodes); },
    replaceChildren() { this.children = []; }
  });
  const panel = { id: 'room1', aiBar: makeNode('div') };
  const ctx = {
    JSON,
    state: { rooms: [{ id: 'room1', latest_ai_draft: null }] },
    el: makeNode,
    svgIcon: () => makeNode('svg'),
    document: { createTextNode: text => ({ textContent: text }) },
    $: () => ({ textContent: '' }),
    api: async (...args) => { calls.push(args); },
    refresh: async () => {},
    setNotice: () => {},
    openAiStudioWindow: () => {}
  };
  vm.runInNewContext(fnMatch, ctx);
  ctx.drawLatestAiDraft(panel);
  assert.equal(panel.aiBar.hidden, true, 'hidden when no pending suggestion');

  ctx.state.rooms[0].latest_ai_draft = {
    id: 'draft-9',
    skill_name: '才艺报幕主持',
    priority_vip: false,
    text: '一首《求佛》送给直播间家人们 感谢守护{主播}',
    rendered_text: '一首《求佛》送给直播间家人们 感谢守护小心怡'
  };
  ctx.drawLatestAiDraft(panel);
  assert.equal(panel.aiBar.hidden, false);
  assert.equal(panel.aiBar.children[1].textContent, '一首《求佛》送给直播间家人们 感谢守护小心怡');
  const sendBtn = panel.aiBar.children[2];
  await sendBtn.onclick();
  assert.equal(calls.length, 1);
  assert.equal(calls[0][0], 'ai/send');
  assert.deepEqual([...calls[0][1].room_ids], ['room1']);
  assert.equal(calls[0][1].draft_id, 'draft-9');
});

test('AI Studio measures Douyin UTF-16 units, renders {主播} per room, and warns on cross-room host name conflicts', () => {
  const html = fs.readFileSync('assets/moderation/ai_studio.html', 'utf8');
  const helpers = html.match(/function measureUnits[\s\S]*?function roomDisplayName[\s\S]*?\n\}/)[0];
  const ctx = {
    Array,
    String,
    aiState: {
      rooms: [
        { id: 'r1', platform: 'douyin', anchor_name: '小心怡', ai_profile: { host_nickname: '小心怡' } },
        { id: 'r2', platform: 'wechat_channels', anchor_name: '阿泽', ai_profile: { host_nickname: '阿泽' } }
      ]
    }
  };
  vm.runInNewContext(helpers, ctx);

  const sample = '一首《求佛》送给直播间家人们 希望大家喜欢 感谢大家支持守护小心怡 [抱拳][抱拳][抱拳]';
  assert.equal(ctx.measureUnits(sample, 'douyin'), 46);

  // Single room r1 checked -> no cross-room conflict
  assert.equal(ctx.detectCrossRoomHostConflict(sample, new Set(['r1'])), null);
  // Both rooms r1 & r2 checked while text contains literal "小心怡" -> warns conflict!
  const conflict = ctx.detectCrossRoomHostConflict(sample, new Set(['r1', 'r2']));
  assert.equal(conflict.host, '小心怡');

  // Using {主播} variable renders each room's own host nickname cleanly
  const templated = sample.replace('小心怡', '{主播}');
  assert.equal(ctx.detectCrossRoomHostConflict(templated, new Set(['r1', 'r2'])), null);
  assert.match(ctx.renderTextForRoom(templated, ctx.aiState.rooms[0]), /小心怡/);
  assert.match(ctx.renderTextForRoom(templated, ctx.aiState.rooms[1]), /阿泽/);
});

test('AI Studio preserves talent input DOM node, text, and active focus across repeated SSE applyState refreshes', () => {
  const html = fs.readFileSync('assets/moderation/ai_studio.html', 'utf8');
  assert.ok(html.includes('id="gen-talent-input"'), 'talent input is a persistent static DOM node');
  assert.ok(!/form\.replaceChildren\(\)/.test(html), 'gen-form never wipes its input children');

  const scriptBody = html.match(/<script>([\s\S]*?)<\/script>/)[1]
    .replace(/void refresh\(\);\s*void connectEvents\(\);\s*setInterval[\s\S]*$/, '');

  const nodes = new Map();
  const makeEl = (tag = 'div', text = '', cls = '') => ({
    tag,
    value: '',
    textContent: text ?? '',
    className: cls ?? '',
    hidden: false,
    disabled: false,
    checked: false,
    style: {},
    dataset: {},
    children: [],
    classList: {
      classes: new Set((cls || '').split(/\s+/).filter(Boolean)),
      toggle(c, force) {
        if (force) this.classes.add(c); else this.classes.delete(c);
      }
    },
    append(...kids) { this.children.push(...kids); },
    replaceChildren(...kids) { this.children = [...kids]; },
    setAttribute() {},
    addEventListener() {}
  });
  for (const id of [
    'conn-badge', 'engine-select', 'token-pill', 'notice', 'notice-close', 'feature-switches',
    'rooms-strip', 'scene-tabs', 'gen-form', 'gen-src-select', 'gen-talent-input',
    'gen-dedicate-input', 'gen-hint-input', 'gen-submit-btn', 'recent-talents-row',
    'qtab-pending', 'qtab-all', 'btn-clear-inactive', 'queue-list',
    'quick-input', 'quick-targets', 'quick-send', 'btn-vip-cfg', 'btn-skills', 'btn-ai-settings'
  ]) {
    nodes.set(id, makeEl('input'));
  }

  const talentInput = nodes.get('gen-talent-input');
  const document = {
    activeElement: talentInput,
    getElementById: id => nodes.get(id),
    querySelector: () => null,
    createElement: (tag) => makeEl(tag),
    createElementNS: (_ns, tag) => makeEl(tag),
    createTextNode: (txt) => ({ textContent: txt }),
    body: makeEl('body')
  };
  const ctx = {
    document,
    location: { hash: '#tok', search: '' },
    URLSearchParams,
    JSON, Array, String, Number, Object, Map, Set, Date, Error,
    fetch: async () => ({ ok: true, json: async () => ({}) }),
    setTimeout, clearTimeout, setInterval: () => 0
  };
  vm.runInNewContext(scriptBody, ctx);

  // User starts typing "求" (or pinyin mid-composition) while focused on talentInput
  talentInput.value = '求佛';
  talentInput.oninput();
  let formReplaceCalls = 0;
  nodes.get('gen-form').replaceChildren = () => { formReplaceCalls++; };

  // Simulate multiple live-stream SSE state updates arriving while typing
  for (let seq = 1; seq <= 3; seq++) {
    ctx.applyState({
      config: {
        engine: { mode: 'local_startlux', max_session_tokens: 30000 },
        features: { periodic_copy: true, vip_exclusive_reply: true, talent_intro: true, talent_stage_mc: true, talent_encore: true, lively_cohost: true, invisible_wingman: true },
        vip_reply: { douyin_star_guardian: true, douyin_min_fan_level: 12, wechat_min_fan_level: 7, cooldown_seconds: 30 },
        context: { include_speech: true, max_speech_lines: 3, include_high_score_chat: true, min_chat_score: 70, max_chat_lines: 3 },
        rooms: {}
      },
      skills: [],
      rooms: [{ id: 'dy-1', room_key: 'douyin:1', platform: 'douyin', anchor_name: '小心怡', ai_profile: { host_nickname: '小心怡', recent_talents: ['求佛'] }, control: { connected_pages: 1 } }],
      queue: [{ id: 'd-' + seq, seq, skill_name: '高牌专属', angle: '回应', text: '测试文案' + seq, created_at_ms: Date.now(), engine_used: 'Local', sent_count: 0, dismissed: false, deliveries: {} }],
      usage: { total_tokens: seq * 10, max_session_tokens: 30000, circuit_tripped: false },
      engines: { local_startlux_installed: true, cloud_configured: false }
    });
  }

  assert.equal(formReplaceCalls, 0, 'gen-form children are never replaced during SSE updates');
  assert.equal(document.activeElement, talentInput, 'focus stays on talent input');
  assert.equal(talentInput.value, '求佛', 'typed value is preserved untouched');
  assert.equal(talentInput.hidden, false, 'talent input remains visible in talent-intro scene');

  // IME composition Enter (keyCode 229 / isComposing) must NOT prematurely submit
  let prevented = false;
  talentInput.onkeydown({ key: 'Enter', isComposing: true, keyCode: 229, preventDefault() { prevented = true; } });
  assert.equal(prevented, false, 'IME composition Enter does not trigger form submit');
});

test('AI Studio computes unified API endpoint previews across OpenAI Chat, Anthropic Messages, and OpenAI Responses', () => {
  const html = fs.readFileSync('assets/moderation/ai_studio.html', 'utf8');
  const fnMatch = html.match(/function computeEndpointPreview\(baseUrl, protocol\) \{[\s\S]*?\n\}/)[0];
  const ctx = { URL };
  vm.runInNewContext(fnMatch, ctx);

  assert.equal(ctx.computeEndpointPreview('https://api.tokenplus.cn/v1', 'openai_chat'), 'https://api.tokenplus.cn/v1/chat/completions');
  assert.equal(ctx.computeEndpointPreview('https://api.tokenplus.cn', 'openai_chat'), 'https://api.tokenplus.cn/v1/chat/completions');
  assert.equal(ctx.computeEndpointPreview('https://api.tokenplus.cn/v1/chat/completions', 'openai_chat'), 'https://api.tokenplus.cn/v1/chat/completions');
  assert.equal(ctx.computeEndpointPreview('https://api.tokenplus.cn/v1', 'anthropic_messages'), 'https://api.tokenplus.cn/v1/messages');
  assert.equal(ctx.computeEndpointPreview('https://api.tokenplus.cn/v1', 'openai_responses'), 'https://api.tokenplus.cn/v1/responses');
  assert.equal(ctx.computeEndpointPreview('https://ark.cn-beijing.volces.com/api/v3', 'openai_chat'), 'https://ark.cn-beijing.volces.com/api/v3/chat/completions');
});

test('AI Studio retains partially-failed multi-room draft in pending queue, surfaces error notice, and checks only failed room for retry', () => {
  const html = fs.readFileSync('assets/moderation/ai_studio.html', 'utf8');
  const helpers = html.match(/function roomDisplayName[\s\S]*?function resolveHostForRoom[\s\S]*?\n\}/)
    ? ''
    : '';
  const fns = [
    html.match(/function resolveHostForRoom\(room\) \{[\s\S]*?\n\}/)[0],
    html.match(/function roomDisplayName\(room, idx\) \{[\s\S]*?\n\}/)[0],
    html.match(/function hasFailedDelivery\(item\) \{[\s\S]*?\n\}/)[0],
    html.match(/function isDraftPendingReview\(item\) \{[\s\S]*?\n\}/)[0],
    html.match(/function summarizeSendFailures\(results\) \{[\s\S]*?\n\}/)[0],
  ].join('\n');

  const ctx = {
    Object,
    String,
    aiState: {
      rooms: [
        { id: 'wx-1', platform: 'wechat_channels', anchor_name: '心怡', ai_profile: { host_nickname: '心怡' } },
        { id: 'dy-2', platform: 'douyin', anchor_name: '心怡', ai_profile: { host_nickname: '心怡' } }
      ]
    }
  };
  vm.runInNewContext(fns, ctx);

  // WeChat succeeded (sent_count = 1), Douyin failed -> must remain in pending queue and report Douyin failure!
  const partialDraft = {
    id: 'draft-49',
    dismissed: false,
    sent_count: 1,
    deliveries: {
      'wx-1': { state: 'queued', action_id: 'manual-1', error: null },
      'dy-2': { state: 'error', action_id: null, error: '直播页未连接' }
    }
  };
  assert.equal(ctx.isDraftPendingReview(partialDraft), true, 'partially failed draft stays visible in pending tab');

  const msg = ctx.summarizeSendFailures({
    'wx-1': { ok: true, state: 'queued' },
    'dy-2': { ok: false, error: '请在中控更新抖音脚本并刷新直播页' }
  });
  assert.match(msg, /02 抖音·心怡/);
  assert.match(msg, /请在中控更新抖音脚本并刷新直播页/);
  assert.doesNotMatch(msg, /01 视频号/);
});
