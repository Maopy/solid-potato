const test=require('node:test'),assert=require('node:assert/strict'),vm=require('node:vm'),fs=require('node:fs');
const source=fs.readFileSync('assets/moderation/sdk/likes.js','utf8');
function scheduler(extra={}){
 let now=new Date(2026,9,21,12,3).getTime(),visible=true,room=true,available=true,actions=0;
 const config={mode:'clock',interval_ms:800,every_minutes:10,batch_count:200,missed:'catch_up_once',...extra};
 const c={Date,io:{now:()=>now,visible:()=>visible,inRoom:()=>room,action:async active=>{if(!available||!active())return false;actions++;return true;}},config};vm.createContext(c);vm.runInContext(source+';globalThis.engine=createLikeScheduler(config,io);',c);
 return {engine:c.engine,actions:()=>actions,time:(h,m,s=0)=>{now=new Date(2026,9,21,h,m,s).getTime();},advance:ms=>now+=ms,visible:v=>visible=v,room:v=>room=v,available:v=>available=v};
}
test('natural ten-minute batch waits for the wall clock and attempts exactly 200 actions',async()=>{
 const s=scheduler();s.engine.setEnabled(true);await s.engine.step();assert.equal(s.actions(),0);
 s.time(12,9,59);await s.engine.step();assert.equal(s.actions(),0);
 s.time(12,10);await s.engine.step();assert.equal(s.actions(),1);
 for(let i=1;i<200;i++){s.advance(800);await s.engine.step();}
 assert.equal(s.actions(),200);assert.equal(s.engine.getStatus().remaining,0);s.advance(800);await s.engine.step();assert.equal(s.actions(),200);
});
test('hidden tab crossing many slots catches up at most one whole batch',async()=>{
 const s=scheduler();s.engine.setEnabled(true);s.visible(false);s.time(13,1);await s.engine.step();assert.equal(s.actions(),0);
 s.visible(true);await s.engine.step();for(let i=1;i<200;i++){s.advance(800);await s.engine.step();}
 assert.equal(s.actions(),200);s.advance(800);await s.engine.step();assert.equal(s.actions(),200);assert.equal(s.engine.getStatus().queued_batch,false);
});
test('missing target never builds multiple untouched batches and a configurable skip mode skips missed slots',async()=>{
 const s=scheduler();s.engine.setEnabled(true);s.available(false);s.time(12,10);await s.engine.step();s.time(13,1);await s.engine.step();s.available(true);await s.engine.step();
 for(let i=1;i<200;i++){s.advance(800);await s.engine.step();}assert.equal(s.actions(),200);assert.equal(s.engine.getStatus().remaining,0);
 const skip=scheduler({missed:'skip'});skip.engine.setEnabled(true);skip.time(12,15);await skip.engine.step();assert.equal(skip.actions(),0);skip.time(12,20);await skip.engine.step();assert.equal(skip.actions(),1);
});
test('continuous mode never burst-replays a throttled timer and disabling or changing rooms stops it',async()=>{
 const s=scheduler({mode:'continuous',interval_ms:1000});s.engine.setEnabled(true);await s.engine.step();s.time(14,1);await s.engine.step();assert.equal(s.actions(),2);await s.engine.step();assert.equal(s.actions(),2);
 s.engine.setEnabled(false);s.advance(1000);await s.engine.step();assert.equal(s.actions(),2);
 s.engine.setEnabled(true);s.room(false);await s.engine.step();assert.equal(s.engine.getStatus().enabled,false);assert.equal(s.actions(),2);
});
test('batch size and natural period are configurable and clock rollback does not replay',async()=>{
 const s=scheduler({every_minutes:15,batch_count:3});s.engine.setEnabled(true);s.time(12,15);await s.engine.step();s.advance(800);await s.engine.step();s.advance(800);await s.engine.step();assert.equal(s.actions(),3);
 s.time(11,3);await s.engine.step();assert.equal(s.actions(),3);s.time(11,15);await s.engine.step();assert.equal(s.actions(),4);
});


test('a repeated wall-clock boundary after rollback is not counted a second time',async()=>{
 const s=scheduler({batch_count:1,every_minutes:15});s.engine.setEnabled(true);s.time(12,15);await s.engine.step();assert.equal(s.actions(),1);
 s.time(12,1);await s.engine.step();s.time(12,15);await s.engine.step();assert.equal(s.actions(),1);
});

function controller(platform='wechat_channels.desktop_probe',extra={}){
 const listeners=new Map(),timers=[],intervals=[],saved=new Map();const keys=[],dblclicks=[];let clicks=0,room=true,moderation=false,recording=false,now=1000,lastGrant=-Infinity;
 const body={tagName:'BODY',children:[],dispatchEvent:e=>keys.push({type:e.type,key:e.key,code:e.code,keyCode:e.keyCode,repeat:e.repeat})},node={tagName:'BUTTON',parentElement:body,isConnected:true,disabled:false,children:[],
  matches:s=>s==='button,[role="button"]',closest:()=>null,contains:n=>n===node,getBoundingClientRect:()=>({left:10,top:10,width:20,height:20}),dispatchEvent:e=>{if(e?.type==='dblclick')dblclicks.push(e);else clicks++;}};body.children=[node];
 const document={body,activeElement:body,documentElement:{},hidden:false,querySelectorAll:q=>q.startsWith('body >')||q.startsWith('button[')||q.startsWith('div.')||(platform==='douyin.live_page'&&q==='#LikeLayout')?[node]:[],querySelector:()=>node,elementFromPoint:()=>node,
  addEventListener:(name,fn)=>listeners.set(name,fn),removeEventListener:(name,fn)=>{if(listeners.get(name)===fn)listeners.delete(name);}};
 const window={addEventListener:(name,fn)=>listeners.set(name,fn),removeEventListener:(name,fn)=>{if(listeners.get(name)===fn)listeners.delete(name);},getComputedStyle:()=>({cursor:'pointer'}),localStorage:{getItem:k=>saved.get(k),setItem:(k,v)=>saved.set(k,v)},MouseEvent:class{constructor(type,options){this.type=type;Object.assign(this,options);}},KeyboardEvent:class{constructor(type,options){this.type=type;Object.assign(this,options);}},WXU:{check_live_existing:()=>[null,{contact:{username:'anchor'}}]}};
 node.__reactProps$test={onClick:()=> '登录后即可点赞'};
 const context={window,document,Date:{now:()=>now},BOOT:{adapter_id:platform,room_url:'https://live.douyin.com/123',like_period_ledger:true},likeConfig:{mode:'continuous',interval_ms:800,every_minutes:10,batch_count:200,missed:'catch_up_once',...extra},location:{origin:'https://test',pathname:'/live'},sdk:{onDispose(){},getStatus:()=>({stopped:false,moderation_enabled:moderation,recording}),claimLikePeriod:async initial=>{if(extra.mode==='clock')return {claimed:true,period_end_ms:600000,batch_count:extra.batch_count||200};const cadence=extra.interval_ms||800,claimed=initial||now-lastGrant>=cadence;if(claimed)lastGrant=now;return {claimed,period_end_ms:now+cadence,batch_count:1};},claimLikeAction:async()=>{const cadence=extra.interval_ms||800,claimed=now-lastGrant>=cadence;if(claimed)lastGrant=now;return {claimed,batch_count:1};}},sameRoom:()=>room,
  setInterval:(fn,ms)=>{timers.push(fn);intervals.push(ms);return fn;},clearInterval:fn=>timers.splice(timers.indexOf(fn),1),setTimeout:(fn,ms)=>ms===20?setTimeout(fn,0):setTimeout(fn,ms),clearTimeout};
 vm.createContext(context);vm.runInContext(source+';globalThis.controller=createLikeController(likeConfig);',context);
 return {c:context.controller,context,node,document,timers,intervals,saved,keys,dblclicks:()=>dblclicks.length,dblclickEvents:dblclicks,advance:ms=>now+=ms,clicks:()=>clicks,room:v=>room=v,event:type=>{let prevented=false,stopped=false;listeners.get(type)?.({type,target:node,composedPath:()=>[node,body],preventDefault:()=>prevented=true,stopImmediatePropagation:()=>stopped=true});return {prevented,stopped};}};
}
test('live like settings update and disable the controller without auto-starting',async()=>{
 const s=controller();s.c.dispose();
 const config={enabled:true,mode:'continuous',interval_ms:800,every_minutes:10,batch_count:200,missed:'catch_up_once',target_selector:null};
 s.context.sdk.applyLikesConfig(config);assert.equal(s.context.sdk.likes.getStatus().enabled,false);
 s.context.sdk.likes.setEnabled(true);await Promise.resolve();await Promise.resolve();
 s.context.sdk.applyLikesConfig({...config,interval_ms:1200});assert.equal(s.context.sdk.likes.getStatus().enabled,true);
 assert.equal(s.timers.length,1);
 s.context.sdk.applyLikesConfig({...config,enabled:false});assert.equal(s.context.sdk.likes,null);assert.equal(s.timers.length,0);
});
test('target picker consumes the complete selection gesture without liking, saves its selector and cleans up',async()=>{
 const s=controller();assert.equal(s.c.getStatus().enabled,false);assert.equal(s.clicks(),0);
 s.c.pick();assert.throws(()=>s.c.setEnabled(true),/定位/);
 for(const type of ['pointerdown','mousedown','pointerup','mouseup','click','dblclick'])assert.deepEqual(s.event(type),{prevented:true,stopped:true});
 assert.equal(s.clicks(),0);assert.equal(s.c.getStatus().picking,false);assert.equal(s.saved.size,1);assert.match(s.c.getStatus().selector,/body > button/);
 s.c.dispose();assert.deepEqual(s.event('click'),{prevented:false,stopped:false});assert.equal(s.timers.length,0);
});
test('likes operate while moderation and recording are off, and stop on room change or hidden page',async()=>{
 const s=controller();s.c.setEnabled(true);await Promise.resolve();await s.timers[0]();assert.equal(s.clicks(),1);
 s.c.setEnabled(false);s.document.hidden=true;s.c.setEnabled(true);await Promise.resolve();await s.timers[0]();assert.equal(s.clicks(),1);
 s.document.hidden=false;s.room(false);await s.timers[0]();assert.equal(s.c.getStatus().enabled,false);assert.equal(s.clicks(),1);s.c.dispose();
});
test('Douyin sends separate Z key presses and pauses for editors and hidden pages',async()=>{
 const s=controller('douyin.live_page',{interval_ms:100});
 s.document.querySelectorAll=()=>[];
 s.c.setEnabled(true);await new Promise(r=>setTimeout(r,5));await s.timers[0]();
 assert.deepEqual(s.keys.map(e=>e.type),['keydown','keyup']);
 assert.ok(s.keys.every(e=>e.key==='z'&&e.code==='KeyZ'&&e.repeat===false));
 s.advance(100);await s.timers[0]();assert.equal(s.keys.length,4);
 s.document.activeElement={isContentEditable:true};s.advance(100);await s.timers[0]();assert.equal(s.keys.length,4);assert.equal(s.c.getStatus().reason,'input_busy');
 s.document.activeElement=s.document.body;await s.timers[0]();assert.equal(s.keys.length,6);
 s.document.hidden=true;s.advance(100);await s.timers[0]();assert.equal(s.keys.length,6);
 s.document.hidden=false;s.room(false);await s.timers[0]();assert.equal(s.c.getStatus().enabled,false);
 assert.equal(s.clicks(),0);assert.equal(s.dblclicks(),0);s.c.dispose();
});

test('Douyin releases each Z key after the press delay',async()=>{
 const s=controller('douyin.live_page',{enabled:false,interval_ms:100});
 s.context.sdk.triggerLikeBurst(1);
 assert.deepEqual(s.keys.map(e=>e.type),['keydown']);
 await new Promise(r=>setTimeout(r,35));
 assert.deepEqual(s.keys.map(e=>e.type),['keydown','keyup']);
 s.c.dispose();
});

test('a held Z produces repeat keydown events and one final keyup when a clock batch finishes',async()=>{
 const s=controller('douyin.live_page');s.c.dispose();
 // Exercise scheduler lifecycle separately from wall-clock scheduling in the controller fixture.
 let now=0,held=false;const events=[];
 const c={Date,config:{mode:'clock',every_minutes:10,batch_count:3,interval_ms:800,missed:'catch_up_once'},io:{now:()=>now,inRoom:()=>true,visible:()=>true,claim:async()=>({claimed:true,period_end_ms:600000,batch_count:3}),action:async()=>{events.push(held?'repeat':'down');held=true;return true;},release:()=>{if(held)events.push('up');held=false;}}};
 vm.createContext(c);vm.runInContext(source+';globalThis.engine=createLikeScheduler(config,io);',c);
 c.engine.setEnabled(true);await c.engine.step();now+=800;await c.engine.step();now+=800;await c.engine.step();
 assert.deepEqual(events,['down','repeat','repeat','up']);assert.equal(c.engine.getStatus().remaining,0);
});

test('WeChat skips clicks while any text editor owns focus and resumes without altering the editor',async()=>{
 const s=controller();const editor={isContentEditable:true,textContent:'保留我的草稿',focusCount:0,focus(){this.focusCount++;}};
 s.document.activeElement=editor;s.c.setEnabled(true);await Promise.resolve();await s.timers[0]();assert.equal(s.clicks(),0);assert.equal(s.c.getStatus().reason,'input_busy');assert.equal(s.document.activeElement,editor);assert.equal(editor.textContent,'保留我的草稿');assert.equal(editor.focusCount,0);
 s.document.activeElement=s.document.body;await s.timers[0]();assert.equal(s.clicks(),1);s.c.dispose();
});
test('WeChat automatic detection follows the live player corner and rejects other controls and ambiguous targets',()=>{
 const rect=(left,top,width,height)=>({left,top,width,height,right:left+width,bottom:top+height});
 const make=(label,r)=>({isConnected:true,getAttribute:k=>k==='class'?label:null,getBoundingClientRect:()=>r,closest(){return this;},contains(n){return n===this;}});
 const good=make('live-like-btn',rect(620,790,32,50)),share=make('live-share-btn',rect(570,790,32,50)),recommend=make('live-like-btn',rect(900,790,32,50)),other=make('live-like-btn',rect(580,790,32,50));
 let candidates=[share,recommend,good];
 const doc={querySelectorAll:q=>q.startsWith('.controls__ft')?[]:q==='video'?[{isConnected:true,getBoundingClientRect:()=>rect(0,120,665,600)}]:candidates};
 const c={document:doc,window:{innerHeight:850,getComputedStyle:()=>({cursor:'pointer'})}};vm.createContext(c);vm.runInContext(source+';globalThis.find=()=>findWechatLikeTarget(document,window,()=>true);',c);
 assert.equal(c.find(),good);candidates=[good,other];assert.equal(c.find(),null);candidates=[share,recommend];assert.equal(c.find(),null);
});
test('backend ledger catches up immediately on enable and prevents repeats after toggling or reloading',async()=>{
 let now=new Date(2026,9,22,1,3).getTime(),calls=0,actions=0;const periods=new Set();
 const io={now:()=>now,inRoom:()=>true,visible:()=>true,action:async()=>{actions++;return true;},claim:async()=>{calls++;const start=Math.floor(now/600000)*600000,claimed=!periods.has(start);periods.add(start);return {claimed,period_end_ms:start+600000,batch_count:3};}};
 const c={Date,io,config:{mode:'clock',interval_ms:800,every_minutes:10,batch_count:3,missed:'catch_up_once'}};vm.createContext(c);vm.runInContext(source+';globalThis.make=()=>createLikeScheduler(config,io);',c);
 const first=c.make();first.setEnabled(true);await first.step();assert.equal(actions,1);for(let i=0;i<2;i++){now+=800;await first.step();}assert.equal(actions,3);
 first.setEnabled(false);first.setEnabled(true);await first.step();assert.equal(actions,3);assert.equal(first.getStatus().remaining,0);
 const reloaded=c.make();reloaded.setEnabled(true);await reloaded.step();assert.equal(actions,3);assert.equal(calls,3);
 now=new Date(2026,9,22,1,10).getTime();await reloaded.step();assert.equal(actions,4);
});
test('backend determines the claimed batch size and invalid grants never execute',async()=>{
 let now=0,actions=0;
 const io={now:()=>now,inRoom:()=>true,visible:()=>true,action:async()=>{actions++;return true;},claim:async()=>({claimed:true,period_end_ms:600000,batch_count:2})};
 const c={Date,io,config:{mode:'clock',interval_ms:800,every_minutes:10,batch_count:200,missed:'catch_up_once'}};
 vm.createContext(c);vm.runInContext(source+';globalThis.engine=createLikeScheduler(config,io);',c);
 c.engine.setEnabled(true);await c.engine.step();now+=800;await c.engine.step();now+=800;await c.engine.step();
 assert.equal(actions,2);assert.equal(c.engine.getStatus().remaining,0);
 c.engine.setEnabled(false);c.io.claim=async()=>({claimed:true,period_end_ms:600000,batch_count:10001});c.engine.setEnabled(true);await c.engine.step();
 assert.equal(actions,2);assert.equal(c.engine.getStatus().reason,'backend_unavailable');
});
test('backend failure never falls back to local likes, and disabling during a claim prevents execution',async()=>{
 let now=1000,actions=0,resolve;
 const c={Date,io:{now:()=>now,inRoom:()=>true,visible:()=>true,action:async()=>{actions++;return true;},claim:async()=>{throw Error('offline');}},config:{mode:'clock',interval_ms:800,every_minutes:10,batch_count:200,missed:'catch_up_once'}};
 vm.createContext(c);vm.runInContext(source+';globalThis.engine=createLikeScheduler(config,io);',c);c.engine.setEnabled(true);await c.engine.step();assert.equal(actions,0);assert.equal(c.engine.getStatus().reason,'backend_unavailable');
 now+=3000;c.io.claim=()=>new Promise(r=>resolve=r);const pending=c.engine.step();c.engine.setEnabled(false);resolve({claimed:true,period_end_ms:600000,batch_count:3});await pending;assert.equal(actions,0);assert.equal(c.engine.getStatus().enabled,false);
});
test('the confirmed Channels native cheers selector is unique and independent of screen coordinates',()=>{
 const node={};let candidates=[node];const c={doc:{querySelectorAll:q=>q==='.controls__ft .cheers__wrp .live-opr__btn'?candidates:[]},win:{}};
 vm.createContext(c);vm.runInContext(source+';globalThis.find=()=>findWechatLikeTarget(doc,win,()=>true);',c);assert.equal(c.find(),node);candidates=[node,{}];assert.equal(c.find(),null);
});

test('Douyin clock batch sends exactly one complete Z press per configured action',async()=>{
 const s=controller('douyin.live_page',{mode:'clock',interval_ms:150,batch_count:3});
 s.c.setEnabled(true);await new Promise(r=>setTimeout(r,5));await s.timers[0]();
 assert.equal(s.keys.length,2);s.advance(100);await s.timers[0]();assert.equal(s.keys.length,2);
 s.advance(50);await s.timers[0]();s.advance(150);await s.timers[0]();
 assert.deepEqual(s.keys.map(e=>e.type),['keydown','keyup','keydown','keyup','keydown','keyup']);
 assert.equal(s.c.getStatus().remaining,0);assert.equal(s.dblclicks(),0);s.c.dispose();
});
test('WeChat clock batches use the backend grant and click locally without per-action round-trips',async()=>{
 const s=controller('wechat_channels.desktop_probe',{mode:'clock',batch_count:2,interval_ms:800});
 const claimedRooms=[];
 const origClaim=s.context.sdk.claimLikePeriod;
 s.context.sdk.claimLikePeriod=(initial,room)=>{claimedRooms.push(room);return origClaim(initial);};
 s.context.sdk.claimLikeAction=async()=>{throw Error('WeChat batches must not wait for per-action grants');};
 s.c.setEnabled(true);await new Promise(r=>setTimeout(r,0));
 assert.equal(s.clicks(),1);
 s.advance(800);await s.timers[0]();
 assert.equal(s.clicks(),2);assert.equal(s.c.getStatus().remaining,0);
 assert.deepEqual(claimedRooms,['anchor']);
 s.c.dispose();
});
test('WeChat continuous mode claims once on enable, paces locally at high speed, and ignores cheer heart self-occlusion',async()=>{
 const s=controller('wechat_channels.desktop_probe',{mode:'continuous',interval_ms:100});
 assert.equal(s.intervals[0],33);
 let claims=0;
 s.context.sdk.claimLikePeriod=async(initial,room)=>{claims++;assert.equal(initial,true);assert.equal(room,'anchor');return {claimed:true,period_end_ms:2000,batch_count:1,interval_ms:100};};
 const cheers={contains:n=>n===s.node||n===heart},heart={tagName:'SPAN',closest:sel=>sel==='.cheers__wrp'?cheers:null};
 s.node.closest=sel=>sel==='.cheers__wrp'?cheers:null;
 s.document.elementFromPoint=()=>heart;
 s.c.setEnabled(true);await new Promise(r=>setTimeout(r,0));
 assert.equal(claims,1);assert.equal(s.clicks(),1);
 for(let i=0;i<6;i++){s.advance(100);await s.timers[0]();}
 assert.equal(claims,1);assert.equal(s.clicks(),7);
 // After 7 fast clicks, pause 800ms so WeChat's frontend debounce flushes <10 likes without Ret=-200136.
 s.advance(100);await s.timers[0]();assert.equal(s.clicks(),7);
 s.advance(600);await s.timers[0]();assert.equal(s.clicks(),7);
 s.advance(100);await s.timers[0]();assert.equal(s.clicks(),8);
 const modal={tagName:'DIV',closest:()=>null};
 s.document.elementFromPoint=()=>modal;
 s.advance(100);await s.timers[0]();
 assert.equal(s.clicks(),8);assert.equal(s.c.getStatus().reason,'target_not_found');
 s.c.dispose();
});
test('continuous and clock tick failures back off instead of spinning every 100ms',async()=>{
 let now=1000,calls=0,actions=0;
 const io={now:()=>now,inRoom:()=>true,visible:()=>true,action:async()=>{actions++;return true;},claim:async()=>{calls++;throw Error('proxy_403');}};
 const c={Date,io,config:{mode:'continuous',interval_ms:400,every_minutes:10,batch_count:200,missed:'catch_up_once'}};
 vm.createContext(c);vm.runInContext(source+';globalThis.engine=createLikeScheduler(config,io);',c);
 c.engine.setEnabled(true);await c.engine.step();
 assert.equal(calls,1);assert.equal(actions,0);assert.equal(c.engine.getStatus().reason,'backend_unavailable');
 now+=100;await c.engine.step();now+=400;await c.engine.step();
 assert.equal(calls,1);
 now+=600;io.claim=async()=>({claimed:true,period_end_ms:now+400,batch_count:1});
 await c.engine.step();
 assert.equal(actions,1);assert.equal(c.engine.getStatus().reason,null);
});
test('sdk.triggerLikeBurst runs one-click likes on Douyin and WeChat even when scheduled likes are disabled',async()=>{
 const dy=controller('douyin.live_page',{enabled:false,interval_ms:10});
 dy.context.BOOT.likes={enabled:false,interval_ms:10};
 assert.equal(dy.context.sdk.likes,undefined);
 assert.equal(dy.context.sdk.triggerLikeBurst(3),3);
 await new Promise(r=>setTimeout(r,120));
 assert.equal(dy.keys.length,6);assert.deepEqual(dy.keys.map(e=>e.type),['keydown','keyup','keydown','keyup','keydown','keyup']);assert.equal(dy.dblclicks(),0);
 dy.c?.dispose?.();
 dy.context.sdk.triggerLikeBurst(0);

 const wx=controller('wechat_channels.desktop_probe',{enabled:false,interval_ms:10});
 wx.context.BOOT.likes={enabled:false,interval_ms:10};
 assert.equal(wx.context.sdk.likes,undefined);
 assert.equal(wx.context.sdk.triggerLikeBurst(9),9);
 await new Promise(r=>setTimeout(r,200));
 assert.equal(wx.clicks(),7);
 await new Promise(r=>setTimeout(r,900));
 assert.equal(wx.clicks(),9);
 wx.c?.dispose?.();
});
test('Douyin pairs Z presses when interval_ms >= 450ms and targets document.body over detached activeElement',async()=>{
 const s=controller('douyin.live_page',{mode:'clock',interval_ms:800,batch_count:1});
 s.document.activeElement={tagName:'BUTTON',isConnected:false,dispatchEvent(){throw Error('detached');}};
 s.c.setEnabled(true);
 await new Promise(r=>setTimeout(r,150));
 assert.deepEqual(s.keys.map(e=>e.type),['keydown','keyup','keydown','keyup']);
 s.c.dispose();
});
test('Douyin blurs panel controls, honors handled KeyZ shortcuts, and falls back to #LikeLayout > div when unfocused',async()=>{
 const s=controller('douyin.live_page',{mode:'clock',interval_ms:800,batch_count:1});
 let blurred=false;
 s.document.activeElement={tagName:'BUTTON',closest:q=>q.includes('#live-archive-assistant')?{}:null,blur(){blurred=true;}};
 const origDispatch=s.document.body.dispatchEvent;
 s.document.body.dispatchEvent=e=>{if(e.type==='keydown')e.defaultPrevented=true;origDispatch(e);};
 s.c.setEnabled(true);
 await new Promise(r=>setTimeout(r,120));
 assert.equal(blurred,true);
 assert.deepEqual(s.keys.map(e=>e.type),['keydown','keyup']);
 s.c.dispose();

 const bg=controller('douyin.live_page',{enabled:false,interval_ms:20});
 let surfaceClicks=0;
 const surface={tagName:'DIV',isConnected:true,disabled:false,matches:()=>false,closest:q=>q==='#PlayerLayout'?{contains:()=>true}:null,contains:n=>n===surface,getBoundingClientRect:()=>({left:0,top:0,width:700,height:800}),dispatchEvent:e=>{if(e.type==='click')surfaceClicks++;}};
 bg.document.hasFocus=()=>false;
 bg.document.querySelector=q=>q==='#LikeLayout > div'?surface:bg.node;
 bg.document.elementFromPoint=()=>surface;
 bg.context.sdk.triggerLikeBurst(2);
 await new Promise(r=>setTimeout(r,200));
 assert.equal(surfaceClicks,3);
 bg.c.dispose();
});
