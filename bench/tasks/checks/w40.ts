import {pageEvidence} from "./src/lib/assistant/page"
import {maxAttachment} from "./src/lib/assistant/evidence"
const origin="https://gateway.invalid"
let touched=0
Object.defineProperty(globalThis,'location',{value:{href:origin+'/ui/?preview=1#old',pathname:'/ui/',origin},configurable:true})
Object.defineProperty(globalThis,'document',{value:{querySelector:()=>new Proxy({},{get(){touched++;throw Error("unexpected capture")}})},configurable:true})
const make=(arg:any,text="正文",label="路由")=>pageEvidence({view:'routing',arg},label,{label:'上下文',text},false)
export default [
()=>make("traces/a").text.split("\n\n")[1]===origin+'/ui/#/routing/traces%2Fa',
()=>make(null).text.split("\n\n")[1]===origin+'/ui/#/routing'&&!make(null).text.includes("preview"),
()=>make("界面/乙").text.includes(encodeURIComponent("界面/乙"))&&!make("u@example.invalid").text.includes("example.invalid")&&make("u@example.invalid").text.includes("%5Bemail%5D"),
()=>{const x=make(null);const a=x.text.split("\n\n");return x.label==="路由"&&a[0]==="路由"&&a[3]==="正文"&&a.length===4&&new Date(a[2]).toISOString()===a[2]},
()=>make("",'',"").text.split("\n\n").length===2&&touched===0,
()=>{const s=make("k","A".repeat(maxAttachment)).text;return s.length===maxAttachment&&s.endsWith("\n…")}
]
