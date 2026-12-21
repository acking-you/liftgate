import { revealControls as show } from "./src/lib/textdiff"
const check=(ns:number[])=>ns.every(n=>show(String.fromCodePoint(n))==="[U+"+n.toString(16).toUpperCase()+"]")
export default [
 ()=>show("A\u202eXY\u202cZ")==="A[U+202E]XY[U+202C]Z",
 ()=>check([0x200b,0x200e,0x200f,0xfeff]),
 ()=>check([0x202a,0x202b,0x202c,0x202d,0x202e,0x2066,0x2067,0x2068,0x2069]),
 ()=>show("汉\t字\n👩‍💻\u200c")==="汉\t字\n👩‍💻\u200c",
 ()=>show("\0\u001b\r\u007f")==="␀␛␍␡",
 ()=>show("[U+FEFF]a\ufeff\ufeff")==="[U+FEFF]a[U+FEFF][U+FEFF]"&&show("")===""
]
