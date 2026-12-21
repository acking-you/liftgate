import {harnessLimits as limits} from "./src/components/ProviderModelLimits"
export default [
()=>limits(1000000,950000).join()==="500000,425000",
()=>limits(999999,900000).join()==="999999,900000"&&limits(17,0).join()==="17,14",
()=>limits(1500000,800000,200001).join()==="200001,170000",
()=>limits(100,20,120,140).join()==="100,100"&&limits(100,110)[1]===100,
()=>limits(0,0,4000).join()==="4000,3400"&&limits(50000,800,4200,999).join()==="4200,999",
()=>limits(1500000,400000,-1,0).join()==="500000,425000"&&limits(8,5,0,-1)[1]===5
]
