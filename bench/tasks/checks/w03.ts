import {diffLines as diff} from "./src/lib/textdiff"
const ops=(x:string,y:string)=>diff(x,y).lines.map(z=>z.op[0]).join("")
export default [
 ()=>ops("a\nx\nb","a\ny\nb")==="cdac",
 ()=>ops("a\nb\nc","d\ne")==="dddaa"&&ops("1\n2\nx\n3","3\n2\nx\n4")==="daccda",
 ()=>{let r=diff("甲\n乙\n丙\n","甲\n丙\n丁\n");return r.lines[2]?.text==="丙"&&r.lines[2]?.oldNo===3&&r.lines[2]?.newNo===2&&r.added===1&&r.removed===1},
 ()=>ops("","a\nb\n")==="aa"&&ops("a\n","a")==="cd"&&ops("a","a\n")==="ca"&&ops("","")==="",
 ()=>ops("a\nb\nc","b\nc\na")==="dcca"&&ops("b\nc\na","a\nb\nc")==="accd"&&ops("x\na\ny","x\na\nz")==="ccda",
 ()=>{let r=diff("x\n".repeat(1800),"y\n".repeat(1700));return r.coarse&&r.added===1700&&r.removed===1800&&r.lines[1799]?.op==="del"&&r.lines[1800]?.op==="add"}
]
