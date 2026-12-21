import * as api from "./src/lib/latency"
const f=api.latencyTone,g=api.LATENCY_SCALES
const check=(s:any,a:number,b:number,c:number)=>[a-1,a,b-1,b,c-1,c].map(x=>f(x,s)).join()==='ok,neutral,neutral,warn,warn,err'
export default [
()=>check(api.TTFT_SCALE,3000,10000,30000),
()=>check(api.ELAPSED_SCALE,15000,60000,180000),
()=>check(api.TOOL_SCALE,2000,30000,120000),
()=>g.ttft===api.TTFT_SCALE&&g.elapsed===api.ELAPSED_SCALE&&g.tool===api.TOOL_SCALE,
()=>check({ok:5,neutral:15,warn:67},5,15,67),
()=>f(0,g.tool)==='ok'&&f(1e9,g.ttft)==='err'
]
