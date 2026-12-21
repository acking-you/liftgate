import * as a from "./src/lib/probes"
const s=Object.freeze({status:"running",firstTokenAt:null,text:"",chars:0,thinkingChars:0,taskId:null,clipped:false})
const event=(run:any,kind:string,extra:any={},t=55)=>a.applyProbeEvent(run,{kind,...extra} as any,t)
const text=(x:string,r:any=s)=>event(r,'text',{delta:x})
export default [
()=>text('😀a').chars===2&&text('😀a').text==='😀a'&&text('😀a').firstTokenAt===55&&s.text==='',
()=>{const one=event(s,"task",{taskId:"x"});return one.taskId==="x"&&one.firstTokenAt===null&&one===event(one,"task",{taskId:"x"})},
()=>{const r=text('x',event(event(s,'thinking',{chars:7},0),'thinking',{chars:2}));return r.firstTokenAt===0&&r.thinkingChars===9&&r.chars===1},
()=>{const x=text("a".repeat(65536));const y=text("xyz",x);return !x.clipped&&y.clipped&&y.text==="a".repeat(65533)+"xyz"&&y.chars===65539&&text("",{...y,text:"hi"}).clipped},
()=>{const r=event(s,"incomplete",{reason:"length"});const d=event(r,"done");return r.status==="running"&&d.incomplete==="length"&&d.finishedAt===55&&d.status==="done"&&text("after",d)===d},
()=>{const r=event(s,"error",{message:"missing"});return r.error==="missing"&&r.status==="failed"&&r.finishedAt===55&&event(r,"done")===r}
]
