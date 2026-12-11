// Page-side opt-in scheduling. Never tied to moderation or recording switches.
const createLikeScheduler=(config,io)=>{
  let enabled=false,nextMark=null,remaining=0,queued=false,queuedCount=0,batchAttempts=0,total=0,batches=0,busy=false,lastAction=-Infinity,retryAfter=-Infinity,lastNow=0,reason='disabled',epoch=0,initialClaim=false,intervalMs=config.interval_ms,burstCount=0;
  const claimed=new Set();
  const nextAfter=now=>{const d=new Date(now);d.setMinutes((Math.floor(d.getMinutes()/config.every_minutes)+1)*config.every_minutes,0,0);return d.getTime();};
  const begin=(count=config.batch_count)=>{remaining=count;batchAttempts=0;batches++;};
  const release=()=>io.release?.();
  const setEnabled=value=>{release();epoch++;enabled=!!value;remaining=0;queued=false;queuedCount=0;lastAction=-Infinity;retryAfter=-Infinity;burstCount=0;intervalMs=config.interval_ms;lastNow=io.now();initialClaim=enabled;nextMark=enabled&&config.mode==='clock'?(io.claim?lastNow:nextAfter(lastNow)):null;reason=enabled?null:'disabled';};
  const step=async()=>{
    if(!enabled)return;
    if(!io.inRoom()){setEnabled(false);reason='room_changed';return;}
    if(busy)return;
    const now=io.now();
    if(now<lastNow-1000){release();remaining=0;queued=false;nextMark=config.mode==='clock'?(io.claim?now:nextAfter(now)):null;lastAction=-Infinity;retryAfter=-Infinity;burstCount=0;}lastNow=now;
    if(!io.visible()){release();reason='page_hidden';return;}
    if(io.ready&&!io.ready()){release();reason=io.reason?.()||'target_unavailable';return;}
    if(config.mode==='clock'){
      if(now>=nextMark){
        if(io.claim){
          const generation=epoch;busy=true;
          try{
            const result=await io.claim(initialClaim);
            if(!enabled||epoch!==generation)return;
            if(typeof result.claimed!=='boolean'||!Number.isFinite(result.period_end_ms)||!Number.isSafeInteger(result.batch_count)||result.batch_count<1||result.batch_count>10000)throw Error('invalid period response');
            initialClaim=false;nextMark=Math.max(result.period_end_ms,now+1000);
            if(result.claimed){if(!remaining)begin(result.batch_count);else if(batchAttempts>0){queued=true;queuedCount=result.batch_count;}}
          }catch(_){if(enabled&&epoch===generation){reason='backend_unavailable';nextMark=now+3000;}return;}
          finally{busy=false;}
        }else{
          const slot=nextMark,late=now-slot;nextMark=nextAfter(now);
          if(!claimed.has(slot)&&(config.missed==='catch_up_once'||late<=3000)){claimed.add(slot);if(claimed.size>128)claimed.delete(claimed.values().next().value);if(!remaining)begin();else if(batchAttempts>0)queued=true;}
        }
      }
      if(!remaining){release();reason='waiting_clock';return;}
    }
    let clockGrant=false;
    if(config.mode==='clock'&&io.tick){
      if(now<retryAfter)return;
      const generation=epoch;busy=true;
      try{
        const result=await io.tick();
        if(!enabled||epoch!==generation||!io.inRoom()||!io.visible())return;
        if(typeof result.claimed!=='boolean'||result.batch_count!==1)throw Error('invalid clock grant');
        if(!result.claimed){reason='waiting_interval';return;}
        clockGrant=true;
      }catch(_){if(enabled&&epoch===generation){reason='backend_unavailable';retryAfter=now+1000;}return;}
      finally{busy=false;}
    }else if(config.mode==='continuous'&&io.claim&&initialClaim){
      if(now<retryAfter)return;
      const generation=epoch;busy=true;
      try{
        const result=await io.claim(true);
        if(!enabled||epoch!==generation||!io.inRoom()||!io.visible())return;
        if(typeof result.claimed!=='boolean'||result.batch_count!==1)throw Error('invalid continuous grant');
        if(Number.isSafeInteger(result.interval_ms)&&result.interval_ms>=33&&result.interval_ms<=60000)intervalMs=result.interval_ms;
        initialClaim=false;
        if(!result.claimed){reason='waiting_interval';return;}
      }catch(_){if(enabled&&epoch===generation){reason='backend_unavailable';retryAfter=now+1000;}return;}
      finally{busy=false;}
    }else{
      const burstPause=config.burst_size&&intervalMs<config.burst_pause_ms?config.burst_pause_ms:0;
      if(burstPause&&now-lastAction>=burstPause)burstCount=0;
      const waitMs=burstPause&&burstCount>=config.burst_size?burstPause:intervalMs;
      if(now-lastAction<waitMs)return;
    }
    busy=true;const generation=epoch;
    try{
      const success=await io.action(()=>enabled&&epoch===generation&&io.inRoom()&&io.visible());
      if(success){
        const actionAt=io.now();
        if(config.burst_size&&actionAt-lastAction>=(config.burst_pause_ms||Infinity))burstCount=0;
        total++;lastAction=actionAt;burstCount++;reason=null;
      }else {release();reason=io.reason?.()||'target_unavailable';}
      if(enabled&&epoch===generation&&config.mode==='clock'&&(success||clockGrant)){remaining--;batchAttempts++;if(!remaining&&queued){queued=false;begin(queuedCount||config.batch_count);queuedCount=0;}else if(!remaining)release();}
    }catch(_){setEnabled(false);reason='click_error';}
    finally{busy=false;}
  };
  return {setEnabled,step,getStatus:()=>({enabled,mode:config.mode,next_at_ms:nextMark,remaining,queued_batch:queued,total_attempts:total,batches,busy,reason}),dispose:()=>setEnabled(false)};
};
// Match a native like control by semantics and its position relative to the live player.
// Coordinates only constrain candidates; they are never used as a click target.
const findWechatLikeTarget=(doc,win,isVisible)=>{
  const native=Array.from(doc.querySelectorAll('.controls__ft .cheers__wrp .live-opr__btn')).filter(isVisible);
  if(native.length)return native.length===1?native[0]:null;
  const videos=Array.from(doc.querySelectorAll('video')).filter(n=>n.isConnected).map(n=>n.getBoundingClientRect()).filter(r=>r.width>=180&&r.height>=120);
  const main=videos.sort((a,b)=>b.width*b.height-a.width*a.height)[0];
  const nearby=main?videos.filter(r=>r.left<main.right+8&&r.right>main.left-8&&r.top<main.bottom+8&&r.bottom>main.top-8):[];
  const media=nearby.length?{left:Math.min(...nearby.map(r=>r.left)),right:Math.max(...nearby.map(r=>r.right)),top:Math.min(...nearby.map(r=>r.top)),bottom:Math.max(...nearby.map(r=>r.bottom))}:null;
  const matches=new Set();
  const candidates=doc.querySelectorAll('[aria-label*="点赞"],[title*="点赞"],[class*="like" i],[class*="praise" i],[class*="thumb" i],svg use');
  for(const icon of Array.from(candidates).slice(0,200)){
    const label=[icon.getAttribute?.('aria-label'),icon.getAttribute?.('title'),icon.getAttribute?.('class'),icon.getAttribute?.('href'),icon.getAttribute?.('xlink:href')].filter(Boolean).join(' ');
    if(!/(?:点赞|(?:^|[\s_#-])(?:like|praise|thumbs?(?:up)?)(?:[\s_-]|$))/i.test(label)||/dislike|unlike|animation|count|list|comment/i.test(label))continue;
    let node=icon.closest?.('button,[role="button"]');
    if(!node){for(let n=icon,depth=0;n&&n!==doc.body&&depth<4;n=n.parentElement,depth++){if(win.getComputedStyle(n).cursor==='pointer'){node=n;break;}}}
    if(!node||!isVisible(node))continue;
    const r=node.getBoundingClientRect();
    if(r.width<16||r.height<16||r.width>100||r.height>100)continue;
    if(media){const cx=r.left+r.width/2,cy=r.top+r.height/2;if(cx<media.right-100||cx>media.right+8||cy<media.top+(media.bottom-media.top)*.6||cy>win.innerHeight)continue;}
    else if(!/点赞/.test(label))continue;
    matches.add(node);
  }
  const controls=[...matches].filter(n=>![...matches].some(other=>other!==n&&other.contains(n)));
  return controls.length===1?controls[0]:null;
};
const findDouyinLikeTarget=(doc,isVisible)=>{
  const native=Array.from(doc.querySelectorAll('#LikeLayout')).filter(isVisible);
  return native.length===1?native[0]:null;
};
const createLikeController=config=>{
  const isDouyin=BOOT.adapter_id==='douyin.live_page';
  // WeChat aggregates rapid clicks via a ~600ms trailing debounce and rejects
  // oversized batches with Ret=-200136; flush every 7 fast clicks with an 800ms pause.
  // Douyin sends one complete Z key press per like at config.interval_ms.
  const scheduleConfig=isDouyin?config:{...config,burst_size:7,burst_pause_ms:800};
  const key='live-archive-like-target:'+location.origin+location.pathname;
  let selector=config.target_selector||'',picked=null,picking=false,selectionTimer=null,lastReason=null,roomIdentity=null;
  const currentIdentity=()=>{if(isDouyin)return BOOT.room_url;try{const [error,profile]=window.WXU?.check_live_existing?.({silence:true})||[];if(error)return null;return profile?.contact?.username||profile?.username||profile?.author?.username||null;}catch(_){return null;}};
  if(!selector)try{selector=window.localStorage?.getItem(key)||'';}catch(_){}
  const insidePanel=n=>!!n?.closest?.('#live-archive-assistant,#live-archive-moderation-panel');
  const visible=n=>{
    if(!n||!n.isConnected||n===document.body||n===document.documentElement||insidePanel(n)||n.matches?.('input,textarea,[contenteditable="true"],a[href]')||n.disabled||n.closest?.('[hidden],[inert],[aria-hidden="true"],[aria-disabled="true"]'))return false;
    const r=n.getBoundingClientRect(),style=window.getComputedStyle(n);
    if(!r.width||!r.height||style.display==='none'||style.visibility==='hidden'||style.opacity==='0')return false;
    if(!document.elementFromPoint)return true;
    const top=document.elementFromPoint(r.left+r.width/2,r.top+r.height/2);
    if(!top)return false;
    if(n===top||n.contains(top))return true;
    // Floating cheer hearts/combo badges spawn inside .cheers__wrp over the button center;
    // Douyin's #PlayerLayout hosts transparent danmaku/tip overlays above #LikeLayout.
    const container=isDouyin?n.closest?.('#PlayerLayout'):n.closest?.('.cheers__wrp');
    return !!container&&container.contains(top)&&!insidePanel(top);
  };
  let readyNode=null;
  const target=()=>{
    if(!config.target_selector){
      const native=isDouyin?findDouyinLikeTarget(document,visible):findWechatLikeTarget(document,window,visible);
      if(native){lastReason=null;return native;}
    }
    if(picked&&visible(picked))return picked;
    const query=selector||(isDouyin?'#LikeLayout':'button[aria-label="点赞"],[role="button"][aria-label="点赞"],button[title="点赞"],[role="button"][title="点赞"]');
    let nodes;try{nodes=Array.from(document.querySelectorAll(query)).filter(visible);}catch(_){lastReason='invalid_selector';return null;}
    if(nodes.length!==1){lastReason=nodes.length?'target_not_unique':'target_not_found';return null;}
    lastReason=null;return nodes[0];
  };
  const editorFocused=()=>{const n=document.activeElement;return n?.isContentEditable||n?.matches?.('input,textarea,select,iframe,[role="textbox"],[role="combobox"]')||n?.closest?.('[contenteditable="true"],[role="textbox"],[role="combobox"]');};
  let lastDouyinClickAt=-Infinity;
  const gesture=async active=>{
    const cached=readyNode;readyNode=null;
    if(!active())return false;
    if(editorFocused()){lastReason='input_busy';return false;}
    if(isDouyin){
      if(insidePanel(document.activeElement))try{document.activeElement.blur?.();}catch(_){}
      const node=(document.body&&document.body.isConnected!==false)?document.body:(document.activeElement||document);
      if(!node||typeof node.dispatchEvent!=='function'||typeof window.KeyboardEvent!=='function'){lastReason='keyboard_unavailable';return false;}
      const options={key:'z',code:'KeyZ',keyCode:90,which:90,bubbles:true,cancelable:true,composed:true,repeat:false};
      const pressOnce=async()=>{
        const down=new window.KeyboardEvent('keydown',options);
        try{node.dispatchEvent(down);await new Promise(resolve=>setTimeout(resolve,20));}
        finally{node.dispatchEvent(new window.KeyboardEvent('keyup',options));}
        return !!down.defaultPrevented;
      };
      const handled=await pressOnce();
      if(handled){lastReason=null;return true;}
      if(typeof document.hasFocus==='function'&&!document.hasFocus()){
        const surface=document.querySelector?.('#LikeLayout > div')||document.querySelector?.('#LikeLayout')?.firstElementChild;
        if(surface&&visible(surface)&&typeof window.MouseEvent==='function'){
          const clickSurface=()=>{
            const r=surface.getBoundingClientRect();
            surface.dispatchEvent(new window.MouseEvent('click',{bubbles:true,cancelable:true,view:window,detail:1,button:0,clientX:r.left+r.width/2,clientY:r.top+r.height/2}));
            lastDouyinClickAt=Date.now();
          };
          if(Date.now()-lastDouyinClickAt>=450){
            clickSurface();
            if(!active()){lastReason=null;return false;}
            await new Promise(resolve=>setTimeout(resolve,60));
            if(!active()){lastReason=null;return false;}
          }
          clickSurface();
          lastReason=null;return true;
        }
      }
      if(Number(scheduleConfig.interval_ms)>=450){
        if(!active()){lastReason=null;return false;}
        await new Promise(resolve=>setTimeout(resolve,60));
        if(!active()){lastReason=null;return false;}
        await pressOnce();
      }
      lastReason=null;return true;
    }
    const node=cached?.isConnected?cached:target();if(!node)return false;
    const r=node.getBoundingClientRect();
    node.dispatchEvent(new window.MouseEvent('click',{bubbles:true,cancelable:true,view:window,detail:1,button:0,clientX:r.left+r.width/2,clientY:r.top+r.height/2}));
    return true;
  };
  const engine=createLikeScheduler(scheduleConfig,{now:()=>Date.now(),inRoom:()=>sameRoom()&&!sdk.getStatus().stopped&&(!roomIdentity||currentIdentity()===roomIdentity),visible:()=>!document.hidden&&!picking,ready:()=>{readyNode=null;if(editorFocused()){lastReason='input_busy';return false;}if(isDouyin)return !!(document.body||document.activeElement||document)&&typeof window.KeyboardEvent==='function';readyNode=target();return !!readyNode;},claim:BOOT.like_period_ledger?initial=>{readyNode=null;return sdk.claimLikePeriod(initial,isDouyin?undefined:roomIdentity);}:undefined,action:gesture,reason:()=>lastReason});
  const selectionEvents=['pointerdown','pointerup','mousedown','mouseup','click','dblclick'];
  const stopPicking=()=>{picking=false;clearTimeout(selectionTimer);for(const event of selectionEvents)document.removeEventListener(event,select,true);document.removeEventListener('keydown',escape,true);};
  const escape=e=>{if(e.key==='Escape'){e.preventDefault();e.stopImmediatePropagation();stopPicking();}};
  const cssPath=node=>{
    const parts=[];
    for(let n=node;n&&n!==document.body;n=n.parentElement){
      const tag=n.tagName?.toLowerCase();if(!tag)return '';
      const siblings=Array.from(n.parentElement?.children||[]).filter(s=>s.tagName===n.tagName);
      parts.unshift(tag+':nth-of-type('+(siblings.indexOf(n)+1)+')');
      const query='body > '+parts.join(' > ');
      if(query.length>1024)return '';
      if(document.querySelectorAll(query).length===1&&document.querySelector(query)===node)return query;
    }
    return '';
  };
  const select=e=>{
    if(insidePanel(e.target))return;
    e.preventDefault();e.stopImmediatePropagation();
    if(e.type!=='click'||!picking)return;
    const path=e.composedPath?.()||[e.target];
    let node=path.find(n=>n?.matches?.('button,[role="button"]'));
    if(!node)node=path.find(n=>n?.tagName&&n.tagName.toLowerCase()!=='path'&&n.tagName.toLowerCase()!=='svg'&&n.getBoundingClientRect&&window.getComputedStyle(n).cursor==='pointer');
    if(!node||!visible(node)){lastReason='selection_not_control';return;}
    const query=cssPath(node);if(!query){lastReason='selection_not_unique';return;}
    selector=query;picked=node;lastReason=null;picking=false;
    try{window.localStorage?.setItem(key,selector);}catch(_){}
    // Keep the rest of this gesture, including a possible double-click, blocked.
    selectionTimer=setTimeout(stopPicking,300);
  };
  const pick=()=>{
    if(isDouyin)return;
    engine.setEnabled(false);
    if(picking){stopPicking();return;}
    stopPicking();picking=true;lastReason=null;
    for(const event of selectionEvents)document.addEventListener(event,select,true);
    document.addEventListener('keydown',escape,true);
  };
  const timerMs=Math.max(16,Math.min(100,Math.floor(scheduleConfig.interval_ms/3)));
  const timer=setInterval(()=>engine.step(),timerMs);
  const burstIntervalMs=Math.max(10,Number(scheduleConfig.interval_ms)||100);
  const burstSize=Number(scheduleConfig.burst_size)||0;
  const burstPauseMs=Number(scheduleConfig.burst_pause_ms)||0;
  let burstRemaining=0,burstRunning=false,burstTimer=null,burstDisposed=false,burstIdentity=null,burstBatchSent=0;
  const stopBurst=()=>{burstRemaining=0;burstRunning=false;burstBatchSent=0;clearTimeout(burstTimer);burstTimer=null;};
  const runBurstStep=async()=>{
    if(burstDisposed||!burstRunning)return;
    if(burstRemaining<=0||!sameRoom()||sdk.getStatus().stopped||(burstIdentity&&currentIdentity()!==burstIdentity)){stopBurst();return;}
    if(document.hidden||picking||editorFocused()){burstTimer=setTimeout(()=>void runBurstStep(),Math.max(100,burstIntervalMs));return;}
    const ok=await gesture(()=>!burstDisposed&&burstRunning&&sameRoom()&&!sdk.getStatus().stopped&&!document.hidden&&!picking);
    if(!burstDisposed&&burstRunning){
      if(ok){
        burstRemaining-=1;
        burstBatchSent+=1;
        if(burstRemaining<=0){stopBurst();return;}
        const pause=burstSize>0&&burstBatchSent>=burstSize?(burstBatchSent=0,Math.max(burstIntervalMs,burstPauseMs)):burstIntervalMs;
        burstTimer=setTimeout(()=>void runBurstStep(),pause);
      }else{
        burstTimer=setTimeout(()=>void runBurstStep(),Math.max(150,burstIntervalMs));
      }
    }
  };
  const triggerBurst=rawCount=>{
    const count=Math.max(0,Math.min(10000,Math.floor(Number(rawCount)||0)));
    if(!count||burstDisposed)return 0;
    burstIdentity=currentIdentity();
    burstRemaining=Math.min(10000,burstRemaining+count);
    if(!burstRunning){burstRunning=true;burstBatchSent=0;void runBurstStep();}
    return burstRemaining;
  };
  return {setEnabled:value=>{if(value){roomIdentity=currentIdentity();if(!roomIdentity)throw Error('等待当前直播间资料就绪');if(picking)throw Error('请先完成点赞按钮定位');if(!BOOT.like_period_ledger)throw Error('请升级并连接支持点赞控制的新版后台');if(!isDouyin&&!target())throw Error('未识别到原生点赞按钮，请重新打开直播页');}engine.setEnabled(value);if(value)void engine.step();},pick,
    triggerBurst,
    getStatus:()=>({...engine.getStatus(),picking,key_held:false,repeat_interval_ms:null,target_ready:isDouyin?typeof window.KeyboardEvent==='function':!!target(),target_reason:lastReason,selector: isDouyin?null:selector}),
    dispose:()=>{burstDisposed=true;stopBurst();stopPicking();clearInterval(timer);engine.dispose();}};
};
if(typeof BOOT!=='undefined'){
  let likesSignature=JSON.stringify(BOOT.likes||null);
  let burstController=null;
  const getBurstController=()=>{
    if(sdk.likes)return sdk.likes;
    if(!burstController)burstController=createLikeController(BOOT.likes||{enabled:false,every_minutes:10,batch_count:200,interval_ms:100,missed:'catch_up_once'});
    return burstController;
  };
  if(BOOT.likes?.enabled)sdk.likes=createLikeController(BOOT.likes);
  sdk.triggerLikeBurst=count=>getBurstController().triggerBurst(count);
  sdk.applyLikesConfig=config=>{
    if(!config||JSON.stringify(config)===likesSignature)return;
    const active=!!sdk.likes?.getStatus().enabled;
    sdk.likes?.dispose();sdk.likes=null;
    burstController?.dispose();burstController=null;
    BOOT.likes=config;likesSignature=JSON.stringify(config);
    if(config.enabled){sdk.likes=createLikeController(config);if(active){try{sdk.likes.setEnabled(true);}catch(_){}}}
  };
  sdk.onDispose(()=>{sdk.likes?.dispose();burstController?.dispose();});
}
