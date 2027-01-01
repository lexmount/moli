import {readFileSync} from 'node:fs'
import {books,rows,apiOutput,winners} from '../site.mjs'

const seq=n=>Array.from({length:n},(_,i)=>i)
const html=n=>seq(n).map(i=>`<li><b>SKU-${i}</b><i>${(i*31+17)%10007}</i></li>`).join('')
const batch=html(400)
const large=html(12000)
const small=rows(400)
const catalog=seq(5).map(i=>readFileSync(`fixtures/${i+1}.html`,'utf8'))
const lists=seq(24).map(j=>JSON.stringify(seq(1000).map(i=>({id:1000*j+i,qty:(i*9+j)%113}))))
const prices=seq(2500).map(i=>`<li>${(i*43+19)%7919}</li>`).join('')
const bars=seq(28).map(i=>`<div style="position:absolute;left:${i*22+8}px;width:15px;bottom:0;height:${40+Math.round((Math.cos(i*.65)+1)*28+2*i)}px;background:#178975"></div>`).join('')
export const expected={books:books.flat(),dom:rows(12000),api:apiOutput,click:winners}
export function checkBatch(v,r,w){
  return Array.isArray(v)&&v.length===4&&v.every(([id,items],i)=>id===String(r*1000+w*4+i)&&JSON.stringify(items)===JSON.stringify(small))
}
export function resource(path){
  const [,route,index]=path.split('/')
  if(route==='catalog')return catalog[index]
  if(route==='rows')return large
  if(route==='lot')return `<output>${Number(index)}</output>${batch}`
  if(route==='api')return lists[index]
}
function graphics(){
  const canvas=document.createElement('canvas')
  canvas.width=1920
  canvas.height=1080
  const gl=canvas.getContext('webgl2',{antialias:false,depth:false,stencil:false})
  if(!gl)return {error:'No WebGL 2 context'}
  const dbg=gl.getExtension('WEBGL_debug_renderer_info')
  const renderer=gl.getParameter(dbg?dbg.UNMASKED_RENDERER_WEBGL:gl.RENDERER)
  const program=gl.createProgram()
  function attach(type,src){
    const shader=gl.createShader(type)
    gl.shaderSource(shader,src)
    gl.compileShader(shader)
    if(!gl.getShaderParameter(shader,gl.COMPILE_STATUS))throw Error(gl.getShaderInfoLog(shader))
    gl.attachShader(program,shader)
  }
  attach(gl.VERTEX_SHADER,`#version 300 es
  void main(){
    vec2 p=vec2(gl_VertexID==1?3.:-1.,gl_VertexID==2?3.:-1.);
    gl_Position=vec4(p,0,1);
  }`)
  attach(gl.FRAGMENT_SHADER,`#version 300 es
  precision highp float;
  uniform float k;
  out vec4 color;
  void main(){
    vec2 p=(gl_FragCoord.xy-vec2(960.,540.))/540.;
    float a=k*0.037;
    vec2 z=p;
    float total=0.;
    for(int j=0;j<32;j++){
      z=vec2(z.x*z.x-z.y*z.y,2.*z.x*z.y)+vec2(-.73+.1*sin(a),.22+.12*cos(a));
      float radius=dot(z,z);
      total+=1./(1.+radius);
      if(radius>4.)z=p*.5;
    }
    color=vec4(total/32.,abs(z.x),abs(z.y),1.);
    if(gl_FragCoord.x<2.)color=vec4(k/255.,.5,.25,1.);
  }`)
  gl.linkProgram(program)
  if(!gl.getProgramParameter(program,gl.LINK_STATUS))throw Error(gl.getProgramInfoLog(program))
  gl.useProgram(program)
  const u=gl.getUniformLocation(program,'k')
  const pixel=new Uint8Array(4),samples=[]
  let valid=0
  function draw(i){
    gl.uniform1f(u,i)
    gl.drawArrays(gl.TRIANGLES,0,3)
    gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,pixel)
    const ok=pixel[0]===i&&Math.abs(pixel[1]-128)<=1&&pixel[2]===64&&pixel[3]===255
    gl.readPixels(895,490,1,1,gl.RGBA,gl.UNSIGNED_BYTE,pixel)
    if(ok&&pixel[3]===255&&gl.getError()===0)valid++
    samples.push(Array.from(pixel).join(','))
  }
  draw(0)
  const times=[]
  for(let r=0;r<3;r++){
    const t=performance.now()
    for(let i=1;i<=8;i++)draw(8*r+i)
    times.push(performance.now()-t)
  }
  return {renderer,times,valid,unique:new Set(samples).size,samples}
}
export function documentBody(rounds,waves){
return `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Relay field test</title>
<style>
*{box-sizing:border-box}body{margin:0;background:#fff;font:16px Arial,sans-serif;color:#152b38}
#screen{background:#f5f8f7;width:680px;height:320px;position:relative;overflow:hidden}
header{height:52px;line-height:52px;padding-left:24px;background:#152b38;color:white;font-size:19px;font-weight:bold}
#chart{position:absolute;left:24px;top:108px;width:632px;height:162px;background:#e4edeb}
#cursor{position:absolute;top:0;bottom:0;left:0;width:12px;background:#ec5f31}
#name{position:absolute;top:70px;left:24px;font-weight:bold}
#hour{position:absolute;top:284px;left:24px;color:#345551}
#work{width:680px}
</style></head><body>
<div id="screen"><header>Relay / Inventory</header><div id="name">Dispatch volume by hour</div>
<div id="chart">${bars}<div id="cursor"></div></div><div id="hour">Preparing data</div></div>
<button id="sort">Sort</button><div id="work"></div>
<script>
const work=document.getElementById('work')
const items=box=>Array.from(box.querySelectorAll('li'),li=>[li.firstElementChild.textContent,li.children[1].textContent])
const get=path=>fetch(path).then(res=>res.text())
const send=(path,v)=>fetch('/return/'+path,{method:'POST',body:JSON.stringify(v)}).then(res=>res.text())
const group=(n,fn)=>Promise.all(Array.from({length:n},(_,i)=>fn(i)))
document.getElementById('sort').addEventListener('click',()=>{
 const numbers=Array.from(work.querySelectorAll('li'),li=>Number(li.textContent)).filter(n=>n%3===0)
 numbers.sort((a,b)=>b-a)
 work.innerHTML=numbers.map(n=>'<li>'+n+'</li>').join('')
})
async function task(name,r,fn){
 let result
 try{result=await fn()}catch(e){result={error:String(e).slice(0,140)}}
 await send(name+'/'+r,result)
}
async function run(){
 await send('ready',[window.innerWidth,window.innerHeight])
 for(let r=0;r<${rounds};r++){
  await task('books',r,async()=>{
   let answer=[]
   for(let i=0;i<5;i++){
    work.innerHTML=await get('/catalog/'+i+'?r='+r)
    for(const a of Array.from(work.querySelectorAll('article.product_pod'))){
      answer.push([a.querySelector('h3 a').getAttribute('title'),a.querySelector('.price_color').textContent])
    }
   }
   return answer
  })
  await task('dom',r,async()=>{
    work.innerHTML=await get('/rows/0?r='+r)
    return items(work)
  })
  await task('api',r,async()=>{
    work.innerHTML=''
    const lists=await group(24,i=>get('/api/'+i+'?r='+r).then(JSON.parse))
    lists.forEach(list=>list.forEach(row=>{
      if(row.qty>95){const p=document.createElement('p');p.textContent=row.id+':'+row.qty;work.appendChild(p)}
    }))
    return Array.from(work.querySelectorAll('p'),p=>p.textContent)
  })
  await task('click',r,()=>{
    work.innerHTML='${prices}'
    document.getElementById('sort').click()
    return Array.from(work.querySelectorAll('li'),li=>li.textContent)
  })
  work.innerHTML=''
  for(let w=0;w<${waves};w++){
    await task('batch',r+'/'+w,()=>group(4,async i=>{
      const box=document.createElement('div')
      box.innerHTML=await get('/lot/'+(r*1000+w*4+i))
      return [box.querySelector('output').textContent,items(box)]
    }))
  }
 }
 for(let t=0;t<4;t++){
  document.getElementById('cursor').style.left=(20+190*t)+'px'
  document.getElementById('hour').textContent='Sample '+(t+1)+' of 4'
  await send('frame/'+t,t)
 }
 await task('graphics',0,${graphics.toString()})
 await send('done',1)
}
run().catch(e=>send('error',String(e)))
</script></body></html>`
}
