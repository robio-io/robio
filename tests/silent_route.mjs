// SPDX-License-Identifier: MPL-2.0
// A turn-based game can be quiet indefinitely. Lose one direction without
// closing TCP, both after a committed bid and during an idle turn.
import assert from "node:assert/strict"
import {spawn,spawnSync} from "node:child_process"
import {once} from "node:events"
import {mkdtempSync,readFileSync,rmSync} from "node:fs"
import {connect as dial,createServer} from "node:net"
import {tmpdir} from "node:os"
import {join,resolve} from "node:path"
import {createInterface} from "node:readline"
import {setTimeout as sleep} from "node:timers/promises"
import {client} from "./browser_client.mjs"

const fps=process.argv.includes("--fps")
const cli=resolve(process.env.ROBIO || "target/release/robio")
const cwd=mkdtempSync(join(tmpdir(),"robio silent turn "))
const opts={cwd,env:{...process.env,ROBIO_HOME:join(cwd,"profile")}}
const actors=[],pipes=new Set()
let target,route,page,count=0
const bridge=createServer(socket=>{
  assert.ok(target)
  const server=dial({host:"127.0.0.1",port:target})
  const pair={silent:false,id:++count}
  route=pair
  for(const [a,b] of [[socket,server],[server,socket]]){
    pipes.add(a)
    a.setNoDelay(true)
    a.on("data",bytes=>{
      if(!(pair.silent && a===(fps ? socket : server)) && !b.destroyed)b.write(bytes)
    })
    a.on("error",()=>a.destroy())
    a.on("close",()=>{pipes.delete(a);b.destroy()})
  }
})
function run(...args) {
  const result=spawnSync(cli,[...args,"--json"],{...opts,timeout:5000})
  assert.equal(result.status,0,args[0])
  return JSON.parse(result.stdout)
}
async function launch(...args){
  const proc=spawn(cli,[...args,"--json"],{...opts,stdio:["ignore","pipe","ignore"]})
  actors.push(proc)
  const events=createInterface({input:proc.stdout})[Symbol.asyncIterator]()
  const timer=setTimeout(()=>proc.kill("SIGKILL"),10000)
  try{
    const ready=JSON.parse((await events.next()).value)
    assert.equal(ready.event,"ready",args[0])
    return ready
  }finally{clearTimeout(timer)}
}
async function wait(reason,seconds,done){
  const start=performance.now()
  while(!done()){
    if(performance.now()-start>seconds*1000)assert.fail(reason)
    await sleep(50)
  }
  return Math.round(performance.now()-start)
}
try {
  bridge.listen({host:"127.0.0.1",port:0})
  await once(bridge,"listening")
  const ready=await launch("host","game","--example",fps ? "duel" : "cards","--state","room","--port","0",
    "--advertise-port",String(bridge.address().port))
  const [ip,port]=ready.listenAddress.split(":")
  assert.equal(ip,"127.0.0.1")
  target=Number(port)
  run("invite","room","--out","seat.json")
  const relay=await launch("join","seat.json")
  page=client(relay.client,readFileSync(join(cwd,"game","client.html"),"utf8"))
  await wait("missing first baseline",5,()=>page.run("ready"))
  const status=()=>run("room","status","room")
  if(fps){
    page.run("keys.add('KeyW')")
    await wait("missing first FPS acknowledgement",4,()=>page.run("confirmed>=5"))
    const initial=route
    initial.silent=true
    const outage=performance.now()
    await wait("failed to reproduce full intent window",5,()=>page.run("waitingForAck"))
    const [tick,ack]=page.run("[revisionSeen,confirmed]")
    assert.ok(ack>0)
    await sleep(1200)
    assert.equal(route.id,initial.id)
    assert.ok(page.run("ready && revisionSeen")>tick)
    assert.equal(page.run("confirmed"),ack)
    await wait("advancing ticks hid the stalled input stream",11,
      ()=>route!==initial && page.run("ready && !waitingForAck"))
    // A fresh baseline must discard old gestures and speculative motion.
    assert.ok(page.run("keys.size===0 && local.pending.length===0 && sequence===confirmed"))
    assert.equal(page.run("confirmed"),ack)
    page.run("keys.add('KeyD')")
    await wait("new input after recovery was not acknowledged",3,()=>page.run("confirmed")>=ack+5)
    const resumeMs=Math.round(performance.now()-outage)
    const end=status()
    assert.equal(end.journalUsage.accessRecords,4)
    assert.equal(end.seats[0].rejectedClients,0)
    assert.equal(end.seats[0].queueRejections,0)
    assert.equal(end.seats[0].connected,true)
    console.log(JSON.stringify({resumeMs,forwardedConnections:count,stalledAck:ack,
      newAck:end.seats[0].ack,tick:end.tick,rejections:end.seats[0].rejectedClients}))
  }else{
    const initial=route
    initial.silent=true
    assert.equal(page.run("send([1,4])"),1)
    await wait("bid did not reach authoritative game",3,()=>status().seats[0].ack===1)
    assert.equal(page.run("confirmed"),0)
    const bidMs=await wait("lost bid acknowledgement left player stalled",14,
      ()=>route!==initial && page.run("ready && confirmed===1 && state[5]===4"))
    const after=status()
    assert.equal(after.tick,1)
    assert.equal(after.journalUsage.accessRecords,4)
    const next=route
    // Silence longer than a failed handshake must not reconnect a healthy v1 seat.
    await sleep(18000)
    assert.equal(route.id,next.id)
    assert.equal(status().journalUsage.accessRecords,4)
    next.silent=true
    const idleMs=await wait("idle one-way outage left relay stalled",30,
      ()=>route!==next && page.run("ready && confirmed===1 && state[5]===4"))
    const end=status()
    assert.equal(end.tick,1)
    assert.equal(end.seats[0].ack,1)
    assert.equal(end.seats[0].rejectedClients,0)
    assert.equal(end.journalUsage.accessRecords,6)
    assert.equal(end.traffic.inputBytes,7)
    console.log(JSON.stringify({bidMs,idleMs,forwardedConnections:count,acceptedActions:end.tick,
      accessRecords:end.journalUsage.accessRecords,rejections:end.seats[0].rejectedClients}))
  }
}finally{
  page?.close()
  for(const proc of actors.reverse())if(proc.exitCode===null && proc.signalCode===null){
    const done=once(proc,"exit")
    const timer=setTimeout(()=>proc.kill("SIGKILL"),5000)
    proc.kill()
    await done
    clearTimeout(timer)
  }
  bridge.close()
  for(const socket of pipes)socket.destroy()
  rmSync(cwd,{recursive:true,force:true})
}
