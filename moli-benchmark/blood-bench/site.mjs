import {createServer} from 'node:http'
import {readFileSync} from 'node:fs'

const range = n => Array.from({length:n}, (_,i)=>i)
const head = '<!doctype html><html><head><meta charset=utf-8><title>Relay | Browser benchmark</title></head><body>'
const fixtures = range(5).map(i=>readFileSync(`fixtures/${i+1}.html`))
export const books = range(5).map(i=>JSON.parse(readFileSync(`fixtures/${i+1}.json`)))
export const readBook = `Array.from(document.querySelectorAll('article.product_pod'),a=>[a.querySelector('h3 a').getAttribute('title'),a.querySelector('.price_color').textContent])`
const inventory = range(12000).map(i=>`<li data-id="${i}"><b>SKU-${i}</b><span>${(i*31+17)%10007}</span><i>DC ${i%11}</i></li>`).join('')
export const readRows = `Array.from(document.querySelectorAll('li'),a=>[a.firstElementChild.textContent,a.children[1].textContent])`
export const rows = n => range(n).map(i=>[`SKU-${i}`,String((31*i+17)%10007)])
const payloads = range(24).map(j=>range(1000).map(i=>({id:1000*j+i,qty:(i*9+j)%113})))
export const apiOutput = payloads.flat().filter(item=>item.qty>95).map(item=>`${item.id}:${item.qty}`)
const api = head+`<h1>Warehouse queue</h1><section></section><script>
Promise.all(Array.from({length:24},(_,i)=>fetch('/data/'+i).then(r=>r.json()))).then(lists=>{
 const parent=document.querySelector('section')
 lists.forEach(list=>list.forEach(row=>{
 if(row.qty>95){let a=document.createElement('p');a.textContent=row.id+':'+row.qty;parent.appendChild(a)}
 }))
 parent.id='complete'
})
</script>`
export const readApi = `Array.from(document.querySelectorAll('#complete p'),p=>p.textContent)`
const prices = range(2500).map(i=>(i*43+19)%7919)
export const winners = prices.filter(x=>x%3===0).sort((a,b)=>b-a).map(String)
const interaction = head+`<button>Sort available inventory</button><ol>${prices.map(p=>`<li>${p}</li>`).join('')}</ol><script>
document.querySelector('button').addEventListener('click',function(){
  let list=document.querySelector('ol')
  let values=Array.from(list.children,x=>Number(x.textContent)).filter(n=>n%3===0)
  values.sort((a,b)=>b-a)
  list.innerHTML=values.map(n=>'<li>'+n+'</li>').join('')
  list.id='sorted'
})
</script>`
export const click = `(()=>{document.querySelector('button').click();return Array.from(document.querySelectorAll('#sorted li'),n=>n.textContent)})()`
const cards = range(1800).map(i=>`<div class="row"><b>WH-${String(i+1).padStart(4,'0')}</b><span>Bay ${i%9+1}</span><span>${(i*73+397)%1111} units</span><strong>${i%4?'In stock':'Reorder'}</strong></div>`).join('')
const visual = head+`<style>
*{box-sizing:border-box}body{font:20px Arial,sans-serif;color:#192c36;margin:0;background:#f6f8f8}
header{height:80px;background:#152b38;color:white;padding:23px 60px;font-size:28px;font-weight:bold}
header span{float:right;font-size:17px;color:#a1d9c7;margin-top:8px}
main{margin:38px 60px}h1{font-size:40px;letter-spacing:-1px;margin:0 0 12px}
#caption{font-size:19px;color:#637780}#chart{position:relative;height:190px;margin:22px 0;background:#e7eeec}
#needle{position:absolute;top:0;width:22px;height:190px;background:#ee6537;left:0}
.bar{position:absolute;bottom:0;background:#148575;width:16px}
.row{background:white;border-bottom:1px solid #d2dbdf;padding:16px 22px;height:56px;font-size:18px}
.row b,.row span,.row strong{display:inline-block;width:25%}.row strong{color:#148575}
</style><header>Relay / Logistics <span>Inventory monitor</span></header><main><h1>Dispatch volume</h1>
<div id="caption">1,800 locations in network</div><div id="chart">${range(48).map(i=>`<div class="bar" style="left:${i*24+4}px;height:${45+Math.round(Math.sin(i*.4)*22+Math.cos(i*.71)*17+i*1.95)}px"></div>`).join('')}<div id="needle"></div></div>${cards}</main>
<script>function tick(t){document.getElementById('needle').style.left=(48*t)+'px';document.getElementById('caption').textContent='1,800 locations in network   /   Hour '+(t+1)+' of 24';return t}</script>`
const dom = head+'<ul>'+inventory+'</ul>'
const batch = head+'<ul>'+inventory.split('</li>',400).join('</li>')+'</li></ul>'
const data = payloads.map(x=>JSON.stringify(x))
export function start(){
  const server=createServer((req,res)=>{
    const [_,path,id]=req.url.split('?')[0].split('/')
    const content=({book:fixtures[id],dom,api,interaction,visual,data:data[id],batch:batch+`<output>${Number(id)}</output>`,ping:head+'<p>ready</p>'})[path]
    res.writeHead(content?200:404,{'Content-type':(path==='data'?'application/json':'text/html')+'; charset=utf-8','Cache-Control':'no-store'})
    res.end(content&&path!=='book'&&path!=='data'?content+'</body></html>':content||'')
  })
  return new Promise(r=>server.listen(0,'127.0.0.1',()=>r({server,url:`http://127.0.0.1:${server.address().port}`})))
}
