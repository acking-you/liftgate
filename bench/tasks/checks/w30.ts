import * as api from "./src/lib/assistant/evidence"
const e=api.evidence,o=api.onEvidence,p=api.previewEvidence
export default [
()=>{const a:any={},b:any={};const v=e('x','y');let at=0;const stop=o(a,x=>{if(x===v)at++});const k=p(a,v)&&!p(b,v);stop();return k&&at===1&&!p(a,v)},
()=>{let out='';const a:any={origin:'url'},b:any={origin:'url'};const old=o(a,()=>out+='1');o(b,()=>out+='2');o(a,()=>out+='3');old();p(a,e('',''));p(b,e('',''));return out==='32'},
()=>e('t',{x:1,n:true}).text===JSON.stringify({x:1,n:true},null,2)&&e('x','ok').text==='ok',
()=>e('a'.repeat(190),'ok').label.length===160&&e('foo','a'.repeat(api.maxAttachment)).text.length===api.maxAttachment,
()=>{const x=e('t','x'.repeat(api.maxAttachment+4)).text;return x.length===api.maxAttachment&&x.endsWith('\n…')},
()=>{const s='Cookie: synthetic-test-value';return e(s,s).text===api.redact(s)&&e(s,s).label===api.redact(s)&&e(s,s).label!==s}
]
