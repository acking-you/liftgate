import * as api from "./src/lib/highlight"
const t=api.tokenize,l=api.tokenizeLines
const same=(src:string,lang:any)=>t(src,lang).map(x=>x.text).join('')===src
export default [
()=>{const x=t('const total = 42;','js');return x[0].kind==='k'&&x.some(o=>o.kind==='n'&&o.text==='42')&&same('const total = 42;','js')},
()=>{const x=l('/*a\n\nb*/\n','js');return x.length===4&&x[0][0].kind==='c'&&x[1].length===0&&x[2][0].kind==='c'&&x[3].length===0},
()=>t('{"α":2}', 'json').some(x=>x.kind==='p')&&t('def f():\n  # x', 'py').some(x=>x.kind==='c')&&same('  <x a="1"/>  ','xml'),
()=>{const s='const '+'.'.repeat(120001);return t(s,'js').length===1&&t(s,'js')[0].kind===''&&t('a\\b','text')[0].text==='a\\b'},
()=>[ '', ' \n', '\na\n\n\n','no eol','🙂\t\r\n'].every(s=>JSON.stringify(l(s,'text').map(a=>a.map(o=>o.text).join('')))===JSON.stringify(s.split('\n'))),
()=>l('  a = 1\n# tail\n','py').every(line=>line.every(tok=>tok.text.length>0))&&same('echo "$PATH" # hi\n', 'sh')
]
