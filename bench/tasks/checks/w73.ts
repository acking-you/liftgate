import {parseOutputEnvelope as parse,outputReportsFailure as fail,outputSections as sections} from "./src/lib/toolcalls"
const body="=== First ===\nplain\n=== Last ===\nextra\rX\uFEFF"
const mid="Warning: truncated output (original token count: 999)\nTotal output lines: 414\n\n"
const win=s=>"\uFEFF"+s.replaceAll("\n","\r\n")
const script="Script failed\nWall time 2.75 seconds\nOriginal token count: 781\nOutput:\n"
const shell="Chunk ID: 713\nProcess exited with code -2\nWall time: 0.3 seconds\nOutput:\n"
const a=parse(win(script+mid+body)),b=parse(win(shell+body))
export default [
 ()=>a.script==="failed"&&a.truncated===true&&a.body===body&&a.originalTokens===999,
 ()=>a.totalLines===414&&a.wallSeconds===2.75&&b.wallSeconds===.3&&b.chunkId==="713"&&b.exitCode===-2,
 ()=>fail(win(script+body))&&fail(win(shell+body))&&!fail(win("Script completed\nOutput:\nScript failed")),
 ()=>{const v=sections(win(body));return v.length===2&&v[0]?.line===0&&v[0].title==="First"&&v[1].line===2&&v[1].title==="Last"},
 ()=>b.body===body&&parse(win("Script completed\nOutput:\n\nhi\rX\uFEFF")).body==="hi\rX\uFEFF",
 ()=>parse("unrelated\r\nOutput:\r\nmore")===null&&parse(script+body).body===body&&parse(script+body).originalTokens===781
]
