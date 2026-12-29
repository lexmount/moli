import {createServer} from 'node:http'
import {execFileSync} from 'node:child_process'
import {writeFileSync,readFileSync,readdirSync,mkdirSync} from 'node:fs'
import {setTimeout as wait} from 'node:timers/promises'
import {PNG} from 'pngjs'
import {launch} from './launch.mjs'
import {documentBody,resource,expected,checkBatch} from './fixture.mjs'

const [key,folder='pilot',rounds='1',waves='2']=process.argv.slice(2)
const dir=`${folder}/${key}`
mkdirSync(dir,{recursive:true})
const stamp=()=>performance.now()
const rounded=x=>Math.round(x*1000)/1000
const result={key,rounds:+rounds,waves:+waves,started:new Date().toISOString(),events:[],frames:[],requests:{}}
const save=()=>writeFileSync(`${dir}/metrics.json`,JSON.stringify(result,null,2))
const ctrl={}
let ack=0,start=0,finish,graphicsTimer
const done=new Promise(resolve=>{finish=resolve})
const doc=documentBody(+rounds,+waves)
function gpuSample(){
  try{
    const [mib,busy]=execFileSync('nvidia-smi',['--query-gpu=memory.used,utilization.gpu','--format=csv,noheader,nounits'],{timeout:2500,encoding:'utf8'}).trim().split(',').map(Number)
    return {mib,busy}
  }catch{return null}
}
function memory(){
  let count=0,mib=0,missing=0
  const children=new Map()
  for(const id of readdirSync('/proc').filter(x=>/^\d+$/.test(x))){
    try{
      const status=readFileSync(`/proc/${id}/status`,'utf8')
      const parent=status.match(/^PPid:\s*(\d+)/m)[1]
      if(!children.has(parent))children.set(parent,[])
      children.get(parent).push(id)
    }catch{}
  }
  const group=new Set(children.get(String(process.pid)))
  for(const id of group){
    for(const other of children.get(id)||[])group.add(other)
    try{
      let text
      try{text=readFileSync(`/proc/${id}/smaps_rollup`,'utf8')}
      catch{text=readFileSync(`/proc/${id}/smaps`,'utf8')}
      const n=Array.from(text.matchAll(/^Pss:\s+(\d+)/gm),m=>Number(m[1])).reduce((a,b)=>a+b)
      mib+=n/1024
      count++
    }catch{missing++}
  }
  return {mib:rounded(mib),count,missing}
}
function inspect(bytes,t){
  const img=PNG.sync.read(bytes),{data,width,height}=img
  const at=(x,y,color)=>{
    const offset=(y*width+x)*4
    return color.every((c,i)=>Math.abs(data[offset+i]-c)<12)
  }
  for(let y=0;y<height-300;y+=4){
    for(let x=0;x<=width-660;x+=4){
      if(!at(x,y,[21,43,56])||!at(x+640,y,[21,43,56]))continue
      if(!at(x+49+t*190,y+133,[236,95,49])||!at(x+126,y+250,[23,137,117])||!at(x+420,y+114,[228,237,235]))continue
      const crop=new PNG({width:660,height:300})
      PNG.bitblt(img,crop,x,y,660,300,0,0)
      writeFileSync(`${dir}/frame-${t}.png`,PNG.sync.write(crop))
      return true
    }
  }
  if(!t)writeFileSync(`${dir}/unmatched.png`,bytes)
  return false
}
const server=createServer(async(req,res)=>{
  if(result.elapsed){res.writeHead(410).end();return}
  const path=req.url.split('?')[0]
  res.setHeader('cache-control','no-store')
  if(!path.startsWith('/return/')){
    const body=path==='/'?doc:resource(path)
    const kind=path.split('/')[1]
    if(body&&kind)result.requests[kind]=(result.requests[kind]||0)+1
    res.setHeader('content-type',path.startsWith('/api/')?'application/json':'text/html; charset=utf-8')
    if(!body)res.statusCode=404
    res.end(body||'')
    return
  }
  const [,,task,r,w]=path.split('/')
  try{
    const chunks=[]
    for await(const chunk of req)chunks.push(chunk)
    const when=stamp()
    const value=JSON.parse(Buffer.concat(chunks))
    if(task==='ready'){
      if(result.launchMs){res.writeHead(409).end();return}
      result.launchMs=rounded(when-start)
      result.viewport=value
      await wait(300)
    }else if(task==='frame'){
      await wait(170)
      const frame={t:+r}
      try{
        const t=stamp()
        const bytes=ctrl.screen?execFileSync('python3',['-c',`import sys;from PIL import ImageGrab;ImageGrab.grab().save(sys.stdout.buffer,'PNG')`],{maxBuffer:12000000}):await ctrl.shot()
        frame.captureMs=rounded(stamp()-t)
        frame.ok=inspect(bytes,+r)
      }catch(e){frame.error=e.message.split('\n')[0].slice(0,110);frame.ok=false}
      result.frames.push(frame)
      if(+r===3){
        result.beforeGL=gpuSample()
        graphicsTimer=setTimeout(()=>{result.graphics={error:'Graphics deadline'};finish()},15000)
      }
    }else if(task==='graphics'){
      clearTimeout(graphicsTimer)
      result.graphics=value
      result.graphicsElapsed=rounded(when-ack)
      result.afterGL=gpuSample()
    }else if(task==='error')result.error=value
    else if(task!=='done'){
      const ok=task==='batch'?checkBatch(value,+r,+w):JSON.stringify(value)===JSON.stringify(expected[task])
      const row={task,r:+r,w:w===undefined?undefined:+w,ms:rounded(when-ack),ok}
      if(!ok)row.error=value?.error||`length ${value?.length}`
      if(task==='dom'&&+r===0)row.memory=memory()
      result.events.push(row)
    }
    if(task!=='batch')save()
    ack=stamp()
    res.end('ok')
    if(task==='done'||task==='error')finish()
  }catch(e){result.error=e.message;res.end('failed');finish()}
})
await new Promise(r=>server.listen(0,'127.0.0.1',r))
const base=`http://127.0.0.1:${server.address().port}/`
start=stamp()
launch(key,base,ctrl).catch(e=>{console.error(e.message.slice(-1400));result.launchError=e.message.split('\n')[0].slice(0,160);if(!result.launchMs)finish()})
const timer=setTimeout(()=>{result.error='Deadline';finish()},+rounds===1?28000:120000)
await done
clearTimeout(timer)
result.elapsed=rounded(stamp()-start)
save()
console.log(key,result.events.filter(x=>x.ok).length+'/'+result.events.length,result.frames.filter(f=>f.ok).length,result.graphics?.renderer||result.graphics?.error||'-',result.elapsed,result.error||result.launchError||'')
await Promise.race([ctrl.close?.(),wait(2500)]).catch(()=>{})
server.closeAllConnections()
server.close()
process.exit(0)
