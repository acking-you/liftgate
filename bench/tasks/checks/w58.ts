import {splitSseFrames as parse} from "./src/lib/probe-sse"
const frame=(s:string)=>parse(s+"\ndata: x\n\n").frames[0]!
export default [
 ()=>{const x=frame("id: xyz\nretry: 120");return x.id==="xyz"&&x.retry===120&&x.data==="x"},
 ()=>frame("id: foo\nid:   bar \nid: bad\0").id==="  bar "&&frame("id: a\nid:").id==="",
 ()=>["-5","3.2","", " 2","2e3","9007199254740992","12 "].every(r=>frame("retry: "+r).retry===undefined),
 ()=>frame("retry:5\nretry: 0014\nretry: no").retry===14&&frame("retry: 0").retry===0,
 ()=>{const got=parse("id: 42\nevent: foo\ndata: a\ndata:b\n\nretry:8\n\ndata: c\n\n");return got.frames.length===2&&got.frames[0]?.data==="a\nb"&&got.frames[0]?.event==="foo"&&!("id" in got.frames[1]!)&&!("retry" in got.frames[1]!)},
 ()=>{const a=parse("id: aa\r\ndata: 3\r\n\r");return !a.frames.length&&parse(a.rest+"\n").frames[0]?.id==="aa"}
]
