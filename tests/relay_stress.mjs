// SPDX-License-Identifier: MPL-2.0
// Opt-in. Run real relay processes for a room, lose them all and reattach
// clients with no browser history through the same invitations and profiles.
import assert from "node:assert/strict"
import {spawn, spawnSync} from "node:child_process"
import {once} from "node:events"
import {mkdtempSync, renameSync, rmSync} from "node:fs"
import {connect as dial,createServer} from "node:net"
import {tmpdir} from "node:os"
import {join, resolve} from "node:path"
import {createInterface} from "node:readline"

const binary=resolve(process.env.ROBIO || "target/release/robio")
const count=Number(process.env.ROBIO_RELAY_PLAYERS || 100)
assert.ok(Number.isInteger(count) && count>=1 && count<=100)
const cwd=mkdtempSync(join(tmpdir(),"robio relay "))
const profile=who=>({cwd,env:{...process.env,ROBIO_HOME:join(cwd,who)}})
const actors=new Set(), sockets=new Set()
const rounds=[], codes=[], prior=[]
// An opaque local TCP forward, no TLS termination and no external traffic.
const dropIn=process.env.ROBIO_DROP_IN==="1", seats=[]
const isolate=process.env.ROBIO_ISOLATE==="1"
const rematch=process.argv.includes("--rematch")
const fast=rematch && !process.argv.includes("--reconnect")
const flags=fast?7:3
const pages=[],owners=new WeakMap()
const forwarded=process.env.ROBIO_RELAY_FORWARD==="1"
let proxy,targetPort,endpoint,connections=0
const pipes=new Set()
async function forward(){
  proxy=createServer(client=>{
    assert.ok(targetPort)
    const host=dial({host:"127.0.0.1",port:targetPort})
    connections++
    for(const [a,b] of [[client,host],[host,client]]){
      pipes.add(a)
      a.setNoDelay(true)
      a.on("error",()=>a.destroy())
      a.on("close",()=>{pipes.delete(a); b.destroy()})
      a.pipe(b)
    }
  })
  proxy.listen({host:"127.0.0.1",port:0})
  await once(proxy,"listening")
  endpoint="127.0.0.1:"+proxy.address().port
}
const since=start=>Math.round(performance.now()-start)
function run(...args){
  const result=spawnSync(binary,[...args,"--json"],{...profile("owner"),timeout:30000})
  assert.equal(result.status,0,args[0])
  return JSON.parse(result.stdout)
}
async function start(who,code,...args){
  const proc=spawn(binary,[...args,"--json"],{...profile(who),stdio:["pipe","pipe","ignore"]})
  actors.add(proc)
  const lines=createInterface({input:proc.stdout})[Symbol.asyncIterator]()
  proc.stdin.on("error",()=>{})
  proc.stdin.end(code ? code+"\n" : "")
  const timer=setTimeout(()=>proc.kill("SIGKILL"),15000)
  try {
    const value=(await lines.next()).value
    assert.ok(value,"no ready event from "+args[0])
    const ready=JSON.parse(value)
    assert.equal(ready.event,"ready",ready.message)
    return {proc,ready,lines}
  } finally {clearTimeout(timer)}
}
async function stop(proc,signal="SIGTERM"){
  if(proc.exitCode===null && proc.signalCode===null){
    const ended=once(proc,"exit")
    proc.kill(signal)
    const timer=setTimeout(()=>proc.kill("SIGKILL"),8000)
    try {await ended} finally {clearTimeout(timer)}
  }
  actors.delete(proc)
}
async function connect(ready,id,pass,resume=false){
  const url=new URL(ready.client)
  const key=Buffer.from(url.hash.split(":")[1],"hex")
  const socket=new WebSocket("ws://"+url.host+"/play")
  socket.binaryType="arraybuffer"
  sockets.add(socket)
  owners.set(socket,id)
  await new Promise((resolve,reject)=>{
    let welcomed=false,baseline=false
    const timer=setTimeout(()=>fail("timeout"),10000)
    const fail=reason=>{
      clearTimeout(timer)
      reject(new Error("seat "+id+" "+reason))
    }
    socket.onerror=()=>fail("socket error")
    socket.onclose=()=>fail("unexpected close")
    socket.onopen=()=>socket.send(Uint8Array.of(11,2,...key,flags,...Buffer.from(ready.contractId,"hex"),
      ...crypto.getRandomValues(new Uint8Array(16)),...(resume?[id,...prior[id]]:[])))
    socket.onmessage=event=>{
      const frame=Buffer.from(event.data)
      if(!welcomed){
        if(frame.length!==48 || frame[0]!==2 || frame[2]!==id || frame[3]!==100 ||
          frame[31]!==flags || frame.subarray(32).toString("hex")!==ready.contractId)return fail("bad welcome")
        const ticket=frame.subarray(5,21)
        if(prior[id]?.equals(ticket))return fail("unchanged ticket")
        prior[id]=ticket
        welcomed=true
        socket.send(Uint8Array.of(12,...ticket))
        return
      }
      if(frame.length<9)return fail("short frame")
      const ack=frame.readUInt32LE(5)
      if(!baseline){
        if(frame[0]!==3 || ack!==pass)return fail("wrong baseline")
        baseline=true
        socket.send(Uint8Array.of(5,pass+1,0,0,0,17,id,0))
      } else if(ack===pass+1){
        clearTimeout(timer)
        socket.onmessage=null
        resolve()
      }
    }
  })
}
async function round(pass){
  const host=await start("owner",null,"host","island","--port","0","--state","room",
    ...(dropIn ? ["--drop-in"] : []),
    ...(forwarded ? ["--advertise-port",String(proxy.address().port)] : []),
    "--rtt-ms","120","--jitter-ms","20","--loss-pct","5","--reorder-pct","10")
  assert.equal(host.ready.reopened,pass===1)
  assert.equal(host.ready.forwarded,forwarded)
  assert.equal(host.ready.workerIsolation,isolate)
  if(forwarded){
    assert.equal(host.ready.url,"wss://"+endpoint+"/play")
    const [ip,port]=host.ready.listenAddress.split(":")
    assert.equal(ip,"127.0.0.1")
    if(pass)assert.equal(Number(port),targetPort)
    targetPort=Number(port)
  }
  assert.equal(host.ready.dropIn,dropIn)
  if(dropIn){
    const shared=run("invite","room","--drop-in")
    assert.ok(shared.dropIn && shared.seat===null && shared.joinCode)
    if(pass)assert.ok(codes.every(code=>code===shared.joinCode))
    else codes.push(...Array(count).fill(shared.joinCode))
  } else if(!pass)for(let id=0;id<count;id++)
    codes.push(run("invite","room","--seat",String(id),"--code").joinCode)
  const startTime=performance.now(), relays=[], durations=[]
  // Six simultaneous checks stay below the eight-admission per-address cap.
  // All seats share one address. Drop-in adds two initial checks and one on recovery.
  for(let base=0;base<count;base+=6){
    const batch=codes.slice(base,base+6)
    const results=await Promise.allSettled(batch.map(async(code,offset)=>{
      const id=base+offset, time=performance.now()
      const relay=await start("player"+id,code,"join",...(forwarded ? ["--expect-host",endpoint] : []))
      if(forwarded)assert.equal(relay.ready.host,endpoint)
      relays.push(relay.proc)
      pages[id]=relay.ready
      assert.equal(relay.ready.resuming,pass===1)
      assert.equal(relay.ready.contractId,host.ready.contractId)
      assert.equal(relay.ready.dropIn,dropIn)
      if(!pass)seats[id]=relay.ready.seat
      assert.equal(relay.ready.seat,dropIn?seats[id]:id)
      await connect(relay.ready,seats[id],pass)
      durations.push(since(time))
    }))
    const error=results.find(r=>r.status==="rejected")
    if(error)throw error.reason
  }
  const elapsedMs=since(startTime)
  const state=run("room","status","room")
  assert.equal(state.connected,count)
  assert.equal(new Set(seats).size,count)
  assert.equal(state.matchRequests,dropIn?count:0)
  assert.equal(state.journalUsage.partyRecords,dropIn?count:0)
  assert.ok(state.seats.slice(0,count).every(s=>s.connected && s.ack===pass+1 && !s.rejectedClients))
  assert.equal(state.journalUsage.accessRecords,count*(2*(pass+1)+Number(dropIn)))
  durations.sort((a,b)=>a-b)
  const sample={elapsedMs,p95Ms:durations[Math.ceil(.95*count)-1],lateLoops:state.lateLoops,
    connected:state.connected,tick:state.tick,ack:pass+1}
  if(process.env.ROBIO_RELAY_MEMORY==="1"){
    const result=spawnSync("ps",["-o","rss=","-p",relays.map(p=>p.pid).join(",")],{encoding:"utf8"})
    assert.equal(result.status,0)
    const rss=result.stdout.trim().split(/\s+/).map(Number)
    assert.equal(rss.length,count)
    sample.meanRelayRssKiB=Math.round(rss.reduce((a,b)=>a+b,0)/count)
  }
  rounds.push(sample)
  if(!pass)await stop(host.proc,"SIGKILL")
  else {
    if(rematch){
      // A last burst may be in a TCP buffer, a delayed queue, or already
      // committed when the operator switches. None may reach match two.
      const transitions=[...sockets].map(ws=>new Promise((resolve,reject)=>{
        ws.onclose=()=>fast?reject(Error("unexpected rematch disconnect")):resolve()
        if(fast){
          let switching=false,baseline=false
          ws.onmessage=event=>{
            const frame=Buffer.from(event.data)
            if(!switching){
              if(frame[0]!==16)return
              if(frame.length!==18||frame[1]!==2)return reject(Error("wrong match number"))
              switching=true
              // Deliberately send a legal first command before the barrier.
              // Neither this nor the previous seq=3 should ever be applied.
              ws.send(Uint8Array.of(5,1,0,0,0,17,0,0))
              frame[0]=17
              ws.send(frame)
            }else if(!baseline){
              if(frame[0]!==3||frame.readUInt32LE(5)!==0)return reject(Error("stale baseline"))
              baseline=true
              ws.send(Uint8Array.of(5,1,0,0,0,17,owners.get(ws),0))
            }else if(frame.readUInt32LE(5)===1){
              ws.onmessage=null
              resolve()
            }
          }
        }
        ws.send(Uint8Array.of(5,3,0,0,0,17,0,0))
      }))
      const start=performance.now()
      const result=run(...state.rematchNext.slice(1,-1))
      assert.ok(result.started && result.matchNumber===2 && result.tick===0)
      let timer
      try{
        await Promise.race([Promise.all(transitions),new Promise((_,reject)=>{
          timer=setTimeout(()=>reject(Error("match switch timeout")),10000)
        })])
      }finally{clearTimeout(timer)}
      if(!fast){
        sockets.clear()
        for(let base=0;base<count;base+=6){
          await Promise.all(pages.slice(base,base+6).map((page,i)=>connect(page,seats[base+i],0,true)))
        }
      }
      assert.equal(run(...state.rematchNext.slice(1,-1)).started,false)
      const check=run("room","status","room")
      assert.equal(check.matchNumber,2)
      assert.equal(check.connected,count)
      assert.equal(check.matchRequests,dropIn?count:0)
      assert.equal(check.totalTicks,result.totalTicks+check.tick)
      assert.ok(check.seats.slice(0,count).every(s=>s.connected && s.ack===1 && !s.rejectedClients))
      rounds.push({matchNumber:2,sameSocket:fast,elapsedMs:since(start),connected:check.connected,ack:1,
        tick:check.tick,lateLoops:check.lateLoops-state.lateLoops})
    }
    await stop(host.proc)
    const stopped=JSON.parse((await host.lines.next()).value)
    const replay=run("replay","room/match.rbj","--project","island")
    assert.equal(replay.journalHash,stopped.journalHash)
    assert.equal(replay.ticks,stopped.ticks)
    assert.equal(replay.accessRecords,(4+Number(dropIn))*count+(rematch?(fast?1:2*count+1):0))
    assert.equal(replay.matchNumber,rematch?2:1)
    assert.equal(replay.matchTick,stopped.matchTick)
  }
  await Promise.all(relays.map(p=>stop(p,"SIGKILL")))
  for(const socket of sockets)socket.close()
  sockets.clear()
}
try{
  run("init","island","--example","royale",...(isolate?["--isolate"]:[]))
  if(forwarded)await forward()
  await round(0)
  const archive=run("backup","room","--project","island","--out","room.rbb")
  renameSync(join(cwd,"room"),join(cwd,"offline"))
  const recovered=run("restore","room.rbb","--backup-id",archive.backupId,"--project","island","--out","room")
  assert.deepEqual(recovered.replay,archive.replay)
  assert.equal(recovered.replay.accessRecords,count*(2+Number(dropIn)))
  assert.equal(recovered.started,false)
  await round(1)
  if(forwarded)assert.equal(connections,((dropIn?9:6)+Number(rematch&&!fast))*count)
  console.log(JSON.stringify({players:count,rounds,dropIn,workerIsolation:isolate,forwardedConnections:connections,backupBytes:archive.bytes,replayVerified:true}))
}finally{
  for(const socket of sockets)socket.close()
  await Promise.allSettled([...actors].map(p=>stop(p)))
  if(proxy)proxy.close()
  for(const socket of pipes)socket.destroy()
  rmSync(cwd,{recursive:true,force:true})
}
