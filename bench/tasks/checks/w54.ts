import { splitDocBlocks as parse, blockLabel } from "./src/lib/docblocks"
function block(s:string) {const b=parse(s)?.[0];if(b?.kind!=="block")throw new Error();return b}
function attrs(s:string,...pairs:string[][]){return JSON.stringify(block("<image "+s+">x</image>").attrs)===JSON.stringify(pairs)}
export default [
 ()=>attrs("name=[Image #1] id=7",["name","[Image #1]"],["id","7"]),
 ()=>attrs("x = [音频 2]  title\t=\t'中文 标题'",["x","[音频 2]"],["title","中文 标题"]),
 ()=>attrs("flag one=[] two=[a b] final",["flag",""],["one","[]"],["two","[a b]"],["final",""]),
 ()=>blockLabel(block("<image name=[Image #1]>t</image>").attrs)==="[Image #1]",
 ()=>block("<image name=[A B]><image>中</image>x</image>").body==="<image>中</image>x",
 ()=>attrs('checked id = "4 5" path=a/b',["checked",""],["id","4 5"],["path","a/b"])&&parse("x\n<foo>")===null
]
