const s:any=await import("./src/lib/stats")
import {isDeepStrictEqual as eq} from "node:util"
const rec=Object.freeze(["warm_cache_miss","other","warm_cache_miss"].map(reason=>Object.freeze({reason})))
const m={total_input_tokens:30,total_cached_tokens:60,total_cached_write_tokens:10,completed_requests:2}
const summary={low_cache_threshold_bps:7500,stored_low_cache_count:15,total_prompt_tokens:60,total_cached_read_tokens:40,total_cached_write_tokens:1,total_uncached_input_tokens:19,total_cache_hit_rate_bps:6667,warm_cache_hit_rate_bps:8520,evaluated_turns:4,warm_evaluated_turns:3}
const k=s.cacheKpi
export default [
 ()=>{const r=k(summary,m,rec);return r.thresholdBps===7500&&r.storedLow===15&&r.warmMisses===2&&eq(r.stats,s.cacheStats(summary,m))},
 ()=>{const r=k(undefined,m,rec);return r.thresholdBps===5000&&r.storedLow===3&&r.warmMisses===2&&r.stats.hitBps===6000&&r.stats.promptTokens===100},
 ()=>{const r=k({...summary,low_cache_threshold_bps:0,stored_low_cache_count:0},undefined,rec);return r.thresholdBps===0&&r.storedLow===0&&r.warmMisses===2},
 ()=>{const r=k(undefined,undefined,[]);return r.storedLow===0&&r.warmMisses===0&&r.thresholdBps===5000&&r.stats.hitBps===null},
 ()=>eq(k(undefined,{...m,cache_hit_rate_bps:0},rec).stats,s.cacheStats(undefined,{...m,cache_hit_rate_bps:0})),
 ()=>k(summary,m,[{reason:"Warm_cache_miss"},{reason:"cache_miss"}]).warmMisses===0&&k(Object.freeze(summary),Object.freeze(m),rec).stats.warmTurns===3
]
