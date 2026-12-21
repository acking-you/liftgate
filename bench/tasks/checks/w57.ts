import {chatModelsOf} from "./src/lib/chat/wire"
function card(levels:unknown[],def:unknown=" HIGH ") {return chatModelsOf({models:[{slug:"test",supported_reasoning_levels:levels,default_reasoning_level:def}]})[0]!}
export default [
 ()=>card(["high",{effort:"low"},"minimal"," XHigh "]).efforts.join()==="minimal,low,high,xhigh",
 ()=>card(["b","z","max","med","A","low","z","B"]).efforts.join()==="low,max,b,z,med,A,B",
 ()=>card([" ",{},null,2,{effort:5},{effort:""}]).efforts.length===0,
 ()=>card([{effort:" LOW"},"Low","low","MEdiUm",{effort:"medium"}]).efforts.join()==="low,medium",
 ()=>card(["high"]).defaultEffort==="high"&&card([],"  ").defaultEffort===null&&card([]," AbCD ").defaultEffort==="AbCD",
 ()=>chatModelsOf({models:[{slug:"test",visibility:"hide"}]}).length===0&&card(["low"]).id==="test"&&card(["low"]).images
]
