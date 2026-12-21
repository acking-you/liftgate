import * as api from "./src/lib/lowcache"
import { msg } from "./src/lib/i18n"
import { formatDurationMs,formatNumber } from "./src/lib/format"
const c=msg().cache,e=c.explain
const account=(cause?:string,reason="unknown",args:any={})=>api.explainLowCache({reason,diagnostic_cause:cause,cached_read_tokens:0,resolved_model:"Gemini-4",...args} as any)
export default [
()=>api.reasonLabel("warm_cache_miss")===c.reason.warm_cache_miss&&account('first_turn_cold_start')===e.firstTurn,
()=>api.causeLabel("warm_idle_ttl_expired")===c.cause.warm_idle_ttl_expired&&api.causeLabel(undefined)===null&&api.REASON_TONE.warm_cache_miss==="err",
()=>api.routingLabel("persisted_session_resume")===c.routing.persisted_session_resume&&api.routingLabel("prefix_hash")===c.routing.prefix_hash&&api.routingLabel(undefined)==="—",
()=>account("warm_model_switched")===e.modelSwitched(e.previousModel,"Gemini-4")&&account("mid_conversation_cold_rebuild")===e.coldRebuild(e.many),
()=>account("warm_upstream_implicit_miss","unknown",{cached_read_tokens:12,request_metrics:{previous_session_context_tokens:1350,session_idle_ms:30000}})===e.implicitGemini(e.idle(formatDurationMs(30000)),1,e.sharedPrefix(formatNumber(12),formatNumber(1350)),e.sub100k(formatNumber(1350))),
()=>account()===e.unknown&&account(undefined,'warm_partial_hit')===e.warmPartial&&account('warm_upstream_implicit_miss','unknown',{resolved_model:'another'})===e.implicitOther('',e.zeroRead)
]
