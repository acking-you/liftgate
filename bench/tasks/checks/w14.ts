import * as a from "./src/lib/context"
const sample:any=[{parts:[{kind:'image',base64_bytes:11,bytes:1},{kind:'text',bytes:4},{kind:'text',bytes:8,is_developer_instructions:true}]},{parts:[{kind:'text',bytes:6},{kind:'tool_result',bytes:3},{kind:'reasoning',bytes:2},{kind:'tool_call',bytes:5}]}]
const result=()=>a.messagePartComposition(sample)
const order='instructions,text,reasoning,tool_call,tool_result,image'
export default [
()=>result().map(i=>i.value).join()==="8,10,2,5,3,11",
()=>a.partKindOf(sample[0].parts[2])==='instructions'&&a.partKindOf(sample[1].parts[0])==='text'&&a.partKindOf(sample[1].parts[2])==='reasoning',
()=>a.partBytes(sample[0].parts[0])===11&&a.partBytes(sample[1].parts[3])===5,
()=>a.PART_KIND_ORDER.join()===order&&result().map(r=>r.key).join()===order,
()=>a.messagePartComposition([]).map(i=>i.value).join()==="0,0,0,0,0,0",
()=>result().every(i=>i.label===a.partKindLabel(i.key as any)&&i.color===a.partKindColor(i.key as any))&&result()[4].ink==="dark"
]
