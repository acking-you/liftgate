import {parseFragment as parse} from "./src/lib/routing"
const one='{"kind":"instance","instance":"east"}', many='['+one+','+one+']',fence="```"
function same(raw:string,orig:string){return !!parse(raw)&&JSON.stringify(parse(raw))===JSON.stringify(parse(orig))}
export default [
 ()=>same("```json\n"+one+"\n```",one),
 ()=>same("  ~~~JSON  \r\n"+many+"\r\n~~~ \n",many),
 ()=>same(fence+"\n"+JSON.stringify({root:JSON.parse(one)})+"\n"+fence,one),
 ()=>["```js\n"+one+"\n```","```\n"+one+"\n~~~","```"+one+"```","~~~\n{}\n~~~"].every(s=>parse(s)===null),
 ()=>{let b=fence+"\n"+one+"\n"+fence;return [b+"\n备注","说明\n"+b,b+"\n"+b].every(x=>parse(x)===null)},
 ()=>parse(many)?.nodes.length===2&&parse(one)?.nodes[0]?.instance==="east"&&parse("true")===null
]
