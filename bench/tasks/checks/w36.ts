import {breakdownGroups as groups} from "./src/components/UsageBreakdownTable"
import {totalTokens,promptTokens,cacheShare} from "./src/lib/stats"
const yes:any={models:[{}]}, no:any={models:[]}, empty:any={}
const usage={input:2,cached_input:5,cache_write:3,output:10} as any
export default [
()=>groups([],[no]).join()==="provider"&&groups([empty],[empty]).join()==="provider,model",
()=>groups([],[]).join()==="model"&&groups([empty],[]).join()==="model",
()=>groups([],[no,yes]).join()==="pair,provider"&&groups([empty],[yes,no]).join()==="pair,provider,model",
()=>totalTokens(usage)===20&&promptTokens(usage)===10,
()=>cacheShare(usage)===0.5&&cacheShare({...usage,cached_input:0})===0,
()=>cacheShare({input:0,cached_input:0,cache_write:0,output:5} as any)===null
]
