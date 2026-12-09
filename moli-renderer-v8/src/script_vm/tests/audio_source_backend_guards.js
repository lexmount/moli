(async()=>{
 const rows=[],assert=(ok,message)=>{if(!ok)throw Error(message);},check=async(name,fn)=>{try{await fn();rows.push({name,pass:true});}catch(error){rows.push({name,pass:false,message:String(error)});}};
 const pcm=[0.125,0.25,0.375,0.5,0.625,0.75,0.875,1];
 const buffer=new AudioBuffer({length:pcm.length,sampleRate:8000});
 for(const kind of ['buffer','buffer-cleared','borrowed-start','analyser'])await check(kind+'/acquired PCM',async()=>{
  const context=new OfflineAudioContext(1,32,8000),node=context.createBufferSource();
  const analyser=context.createAnalyser();
  buffer.getChannelData(0).set(pcm);
  node.buffer=buffer;
  node.connect(analyser);
  if(kind!=='analyser')analyser.connect(context.destination);
  if(kind==='borrowed-start')AudioScheduledSourceNode.prototype.start.call(node);else node.start();
  if(kind==='buffer-cleared')node.buffer=null;
  buffer.getChannelData(0).fill(-1);
  const rendered=await context.startRendering();
  const audible=kind!=='analyser'&&kind!=='buffer-cleared';
  assert(rendered.getChannelData(0).every((sample,frame)=>sample===(audible?pcm[frame]??0:0)),'rendered acquired samples');
  const bins=new Float32Array(analyser.frequencyBinCount);analyser.getFloatFrequencyData(bins);
  assert(bins.some(Number.isFinite)===(kind!=='buffer-cleared'),'analyser receives acquired samples');
 });
 await check('unsupported worklet rejects rendering and allows a retry',async()=>{
  const context=new OfflineAudioContext(1,32,8000),node=context.createBufferSource();
  await context.audioWorklet.addModule('data:text/javascript,registerProcessor("offline-pcm",class extends AudioWorkletProcessor {});');
  const worklet=new AudioWorkletNode(context,'offline-pcm'),analyser=context.createAnalyser();
  buffer.getChannelData(0).set(pcm);
  node.buffer=buffer;node.connect(worklet).connect(analyser).connect(context.destination);node.start();
  const rendering=context.startRendering();assert(rendering instanceof Promise,'native rejected Promise');let error;try{await rendering;}catch(e){error=e;}
  assert(error instanceof DOMException&&error.name==='NotSupportedError','unimplemented PCM backend');assert(context.state==='suspended','failed render preserves context');
  const bins=new Float32Array(analyser.frequencyBinCount);analyser.getFloatFrequencyData(bins);assert(bins.every(x=>x===-Infinity),'failed render does not commit synthetic input');
  node.disconnect(worklet);node.connect(context.destination);
  const rendered=await context.startRendering();
  assert(rendered.getChannelData(0).every((sample,frame)=>sample===(pcm[frame]??0)),'retry renders the original snapshot');
 });
 await check('stereo PCM with fractional start, detune and natural end',async()=>{
  const context=new OfflineAudioContext(2,32,8000);
  const stereo=new AudioBuffer({numberOfChannels:2,length:4,sampleRate:4000});
  stereo.getChannelData(0).set([0,1,2,3]);
  stereo.getChannelData(1).set([4,5,6,7]);
  const node=new AudioBufferSourceNode(context,{buffer:stereo,detune:1200});
  node.connect(context.destination);
  const ended=new Promise(resolve=>node.addEventListener('ended',resolve,{once:true}));
  node.start(0.5/context.sampleRate,0,3/stereo.sampleRate);
  const rendered=await context.startRendering();
  for(let channel=0;channel<2;++channel) {
   const offset=channel*4;
   assert(rendered.getChannelData(channel).every((sample,frame)=>sample===(frame>=1&&frame<=3?offset+frame-0.5:0)),'resampled stereo channel '+channel);
  }
  assert((await ended).target===node,'natural end dispatches to the source');
 });
 await check('constant/scheduled PCM through analyser',async()=>{
  const context=new OfflineAudioContext(1,32,8000);
  const node=new ConstantSourceNode(context,{offset:-0.25});
  const analyser=context.createAnalyser();
  node.connect(analyser);
  analyser.connect(context.destination);
  node.start(4/context.sampleRate);
  node.stop(19/context.sampleRate);
  const result=await context.startRendering();
  const samples=result.getChannelData(0);
  assert(samples.every((sample,frame)=>sample===(frame>=4&&frame<19?-0.25:0)),'scheduled constant samples');
 });
 for(const kind of ['null-buffer','future-constant','stopped-constant','disconnected-constant','zero-duration-buffer'])await check(kind+'/silence',async()=>{
  const context=new OfflineAudioContext(1,32,8000),node=kind.includes('buffer')?context.createBufferSource():context.createConstantSource();
  if(kind==='zero-duration-buffer'){node.buffer=buffer;node.start(0,0,0);}else node.start(kind==='future-constant'?1:0);
  if(kind==='stopped-constant')node.stop();
  if(kind!=='disconnected-constant')node.connect(context.destination);
  node.__moliAudioSourceStartTime=0;node.__moliAudioSourceStopTime=Infinity;context.__moliAudioContextDestination={};
  const result=await context.startRendering();assert(result.getChannelData(0).every(x=>x===0),'no fabricated oscillator fingerprint');
 });
 await check('buffer setter private state',()=>{
  const context=new AudioContext();try{const node=context.createBufferSource();node.buffer=buffer;node.__moliBufferSourceBufferSet=false;node.__moliBufferSourceBuffer=null;let error;try{node.buffer=buffer;}catch(e){error=e;}assert(error?.name==='InvalidStateError'&&node.buffer===buffer,'public spoof cannot reset native buffer state');}finally{context.close();}
 });
 globalThis.__nodeReplacementResults={rows,passed:rows.filter(r=>r.pass).length,total:rows.length,failures:rows.filter(r=>!r.pass)};return rows.every(r=>r.pass);
})()
