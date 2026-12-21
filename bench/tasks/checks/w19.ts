import * as api from "./src/lib/stats"
const base={mcp_zero_rtt_searches:3,mcp_zero_rtt_spill_reads:7,mcp_zero_rtt_preflight_heals:11,mcp_forwarded_tool_calls:8,mcp_orchestrator_calls:5,mcp_tool_using_turns:4,mcp_patch_calls:7,mcp_multi_file_patch_calls:3,mcp_patch_files_total:19,mcp_tool_results_total:12,mcp_tool_results_spilled:3,context_spills_created:6,context_spills_bytes:71234,passthrough_sessions:8,virtualized_sessions:10}
const run=(over={})=>api.elasticStats({...base,...over} as any)
export default [
()=>run().forwarded===8&&run().orchestrator===5&&run().orchestrationRatio===.625&&run().callsPerToolTurn===2,
()=>run().zeroRttTotal===21&&run().zeroRttSearches===3&&run().zeroRttSpillReads===7&&run().zeroRttPreflight===11,
()=>run().resultsTotal===12&&run().resultsSpilled===3&&run().inlineRatio===.75&&run({mcp_tool_results_spilled:15}).inlineRatio===0,
()=>run({mcp_tool_using_turns:0}).callsPerToolTurn===null&&run({mcp_forwarded_tool_calls:-1}).orchestrationRatio===null&&run({mcp_tool_results_total:0}).inlineRatio===null,
()=>run().patchCalls===7&&run().multiFilePatches===3&&run().patchFiles===19,
()=>run().spillsCreated===6&&run().spillsBytes===71234&&run().passthroughSessions===8&&run().virtualizedSessions===10
]
