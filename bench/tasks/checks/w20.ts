import * as api from "./src/lib/routing"
const n={id:'outer',kind:'pool',nodes:[{kind:'instance',id:'child',instance:'A'}]}
const parse=(x:any)=>api.parseFragment(JSON.stringify(x))
export default [
()=>{const f=parse(n);return f?.liftgate==="route-fragment"&&f.version===1&&f.nodes[0].id==='outer'},
()=>{const f=api.fragmentOf([n] as any);(f.nodes[0] as any).nodes[0].id='test';return n.nodes[0].id==='child'&&f.nodes[0]!==n},
()=>{const r=api.withoutIds([n] as any)[0] as any;return !('id'in r)&&r.nodes[0].id==='child'&&n.id==='outer'},
()=>parse({root:n})?.nodes[0].kind==='pool'&&parse([n,n])?.nodes.length===2&&parse({liftgate:"route-fragment",nodes:[]})?.nodes.length===0,
()=>[[],null,42,[n,{kind:1}],{nodes:[n]},{}].every(v=>parse(v)===null)&&api.parseFragment('{')===null,
()=>{const s:any={fragment:{nodes:[{kind:'instance',instance:'codex'},{kind:'jump',route:'alpha'},n]}};return api.fragmentSummary(s)==='codex, alpha, pool'&&api.fragmentSummary({...s,description:'route'})==='route'}
]
