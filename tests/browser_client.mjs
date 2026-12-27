// SPDX-License-Identifier: MPL-2.0
// Run only trusted generated examples. The DOM and paint operations are stubs.
import assert from "node:assert/strict"
import { setTimeout as sleep } from "node:timers/promises"
import vm from "node:vm"

export function client(url, html, saved=null) {
  const items=new Map()
  const element=id=>{
    if (!items.has(id)) items.set(id,{style:{},lastElementChild:{replaceWith(){}},before(){},append(){},replaceChildren(){},setAttribute(){},getContext:()=>({fillRect(){},fill(){},fillText(){},strokeRect(){},beginPath(){},rect(){},arc(){},lineTo(){},moveTo(){},stroke(){},fill(){}})})
    return items.get(id)
  }
  let nextFrame
  const context=vm.createContext({
    WebSocket, crypto, performance, clearTimeout, location:new URL(url),
    setTimeout:(fn,ms)=>setTimeout(fn,ms).unref(),
    history:{state:saved,replaceState(value){this.state=value}},
    document:{createElement:()=>element(Symbol()),getElementById:element,querySelector:s=>element(s.replace(/^#/,""))},
    requestAnimationFrame:fn=>{nextFrame=fn}
  })
  const run=code=>vm.runInContext(code,context)
  run(html.split("<script>")[1].split("</script>")[0])
  const timer=setInterval(()=>nextFrame?.(performance.now()),10)
  return {
    run,element,
    close(){ clearInterval(timer);run("socket.onclose=null; socket.close()") }
  }
}

export async function waitFor(predicate) {
  const deadline=performance.now()+9000
  while(!predicate()){
    if (performance.now()>deadline) assert.fail("Timed out waiting for "+predicate)
    await sleep(10)
  }
}
