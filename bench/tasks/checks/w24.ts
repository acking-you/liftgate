import * as api from "./src/lib/taskfilter"
const t:any={task_id:"t",phase:"completed",protocol:"openai_responses",resolved_model:"alpha",session_id:"s",requested_model:"beta",cache_hit_rate_bps:2300,prompt_preview:"Read Source"}
const f=(x:any)=>({...api.EMPTY_TASK_FILTER,...x})
const test=(x:any,task=t,ctx:any={thresholdBps:2301,outcomes:new Map()})=>api.matchesTaskFilter(task,f(x),ctx)
export default [
()=>test({})&&test({model:'alpha',session:'s',protocol:'openai_responses'})&&!test({model:'beta'})&&!test({model:'alpha',session:'z'}),
()=>!api.isTaskFilterActive(f({query:' '}))&&['problemsOnly','lowCacheOnly','model','provider','session','protocol','transport','harness','query'].every(k=>api.isTaskFilterActive(f({[k]:k.endsWith('Only')?true:'x'}))),
()=>test({query:'  SouRCE '})&&!test({query:'xx'})&&!test({query:'read',provider:'custom'}),
()=>test({provider:'agy',harness:'unknown'})&&!test({harness:'codex'})&&!test({protocol:'other'}),
()=>test({lowCacheOnly:true})&&!test({lowCacheOnly:true},{...t,cache_hit_rate_bps:2301})&&!test({lowCacheOnly:true},{...t,cache_hit_rate_bps:null}),
()=>!test({problemsOnly:true})&&test({problemsOnly:true},{...t,phase:'failed'})&&test({problemsOnly:true},t,{thresholdBps:0,outcomes:new Map([['t',{failed:0,rejected:1,incomplete:0}]])})
]
