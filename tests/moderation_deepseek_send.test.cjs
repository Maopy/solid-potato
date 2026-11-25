const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

test('adopting a fresh suggestion queues it once for its room; expired suggestions are not sent', async () => {
  const html = fs.readFileSync('assets/moderation/dashboard.html', 'utf8');
  const handler = html.match(/use\.onclick = async \(\) => \{[\s\S]*?\n    \};/)[0];
  let calls = [];
  const ctx = { use:{disabled:false}, panel:{id:'room-a',suggestion:{}}, original:{at:Date.now()}, result:{reply:'你好'}, displayTime:e=>e.at, suggestionMaxAge:()=>30000, api:async (...args)=>{calls.push(args);} };
  vm.runInNewContext(handler, ctx);
  await ctx.use.onclick();
  await ctx.use.onclick();
  assert.equal(calls.length, 1);
  assert.equal(calls[0][0], 'send-message');
  assert.equal(calls[0][1].id, 'room-a');
  assert.equal(calls[0][1].text, '你好');
  assert.match(ctx.panel.suggestion.textContent, /队列/);
  ctx.use.disabled = false; ctx.original.at = Date.now() - 31000;
  await ctx.use.onclick();
  assert.equal(calls.length, 1);
  assert.equal(ctx.panel.suggestion.textContent, '建议已过期，未发送');
});

test('chat and speech use their extended expiry windows', () => {
  const html = fs.readFileSync('assets/moderation/dashboard.html', 'utf8');
  const statement = html.match(/const suggestionMaxAge = [^;]+;/)[0];
  const context = vm.createContext({});
  vm.runInContext(statement + 'globalThis.maxAge = suggestionMaxAge;', context);
  assert.equal(context.maxAge({kind:'chat'}), 30000);
  assert.equal(context.maxAge({kind:'speech'}), 60000);
});

test('expired visible suggestion is reported without overwriting a send in progress', () => {
  const html = fs.readFileSync('assets/moderation/dashboard.html', 'utf8');
  const timer = html.replace(/\r\n/g, '\n').match(/setTimeout\(\(\) => \{\n      if \(!use\.disabled[\s\S]*?\n    \}, Math\.max\([^\n]+\);/)[0];
  let callback;
  const ctx = {use:{disabled:false}, panel:{suggestion:{contains:()=>true,textContent:''}}, original:{at:Date.now()}, displayTime:e=>e.at, suggestionMaxAge:()=>15000, setTimeout:fn=>{callback=fn;}};
  vm.runInNewContext(timer, ctx);
  callback();
  assert.equal(ctx.panel.suggestion.textContent, '建议已过期，未发送');
  ctx.panel.suggestion.textContent = '正在发送'; ctx.use.disabled = true;
  callback();
  assert.equal(ctx.panel.suggestion.textContent, '正在发送');
});

test('long platform message identifiers use short request identifiers and resolve back to the original', async () => {
  const html = fs.readFileSync('assets/moderation/dashboard.html', 'utf8').replace(/\r\n/g, '\n');
  const generate = html.match(/async function generateDeepSeek\(panel\) \{[\s\S]*?\n\}/)[0];
  const now = Date.now();
  const longId = 'chat:' + 'x'.repeat(240);
  const message = '真实消息'.repeat(1600);
  const state = {deepseekEnabled:true, entries:[{id:longId, kind:'chat', at_ms:now, text:message}]};
  const panel = {id:'room', source:{value:'both'}, interval:{value:'60'}, usage:{}, suggestion:{replaceChildren(){}, append(){}}};
  let request;
  const ctx = {view:()=>state, panels:new Map([['room', panel]]), displayTime:e=>e.at_ms, suggestionMaxAge:()=>15000, formatTokenUsage:()=>'', document:{createTextNode:x=>x}, el:()=>({}), setTimeout:()=>{}, api:async (_path, body)=>{request=body; return {target_id:'1', reply:'你好呀'};}};
  vm.runInNewContext(generate, ctx);
  await ctx.generateDeepSeek(panel);
  assert.equal(request.entries[0].id, '1');
  assert.equal(request.entries[0].text, message);
  assert.equal(state.deepseekLastTarget, longId);
});
