// SPDX-License-Identifier: MPL-2.0
// Play generated browser controls to a terminal result. Use real relays and
// signed TLS handshakes. Run only against trusted, bundled Robio examples.
import assert from "node:assert/strict"
import {spawn, spawnSync} from "node:child_process"
import {once} from "node:events"
import {mkdtempSync, readFileSync, rmSync} from "node:fs"
import {tmpdir} from "node:os"
import {join, resolve} from "node:path"
import {createInterface} from "node:readline"
import {browserRows} from "./lab_scenario.mjs"
import {client, waitFor} from "./browser_client.mjs"

const cli=resolve(process.env.ROBIO || "target/release/robio")
const dropIn=process.env.ROBIO_DROP_IN==="1"
const matches=process.argv.includes("--rematch")?2:1
const stats={matchesPerGame:matches,dropIn,games:0, seats:0, clicks:0, expectedViews:0, terminals:0, replays:0}
function run(cwd,...args){
  const out=spawnSync(cli,[...args,"--json"],{cwd,encoding:"utf8",timeout:15000})
  assert.equal(out.status,0,args[0])
  return JSON.parse(out.stdout)
}

async function play(game){
  const cwd=mkdtempSync(join(tmpdir(),"robio lab play "))
  const actors=[], clients=[]
  async function launch(i,code,...args){
    const proc=spawn(cli,[...args,"--json"],{cwd,env:{...process.env,ROBIO_HOME:join(cwd,"profile"+i)},
      stdio:["pipe","pipe","ignore"]})
    const lines=createInterface({input:proc.stdout})[Symbol.asyncIterator]()
    const actor={proc,lines}
    actors.push(actor)
    proc.stdin.on("error",()=>{})
    if(code)proc.stdin.end(code+"\n")
    const timer=setTimeout(()=>proc.kill("SIGKILL"),15000)
    try{
      const ready=JSON.parse((await lines.next()).value)
      assert.equal(ready.event,"ready",ready.message)
      assert.equal(ready.seat,i)
      assert.equal(ready.relayRecovery,true)
      assert.equal(ready.resuming,false)
      return ready
    }finally{clearTimeout(timer)}
  }
  async function stop({proc},graceful=false){
    if(proc.exitCode!==null || proc.signalCode!==null)return
    const end=once(proc,"exit")
    if(graceful)proc.stdin.end()
    else proc.kill()
    const timer=setTimeout(()=>proc.kill("SIGKILL"),8000)
    try{assert.equal((await end)[0],0)}finally{clearTimeout(timer)}
  }
  try{
    const live=game.mode==="live"
    const start=await launch(0,null,"host","arena","--example",game.id,"--port","0",
      "--state","room","--play","--stop-on-eof",...(process.env.ROBIO_ISOLATE==="1"?["--isolate"]:[]),...(dropIn?["--drop-in"]:[]),
      ...(live?["--rtt-ms","120","--jitter-ms","20","--loss-pct","5","--reorder-pct","10"]:[]))
    assert.equal(start.workerIsolation,process.env.ROBIO_ISOLATE==="1")
    assert.equal(start.seats,game.seats)
    assert.equal(start.dropIn,dropIn)
    const pages=[start]
    const shared=dropIn?run(cwd,...start.inviteNext.slice(1,-1)):null
    for(let i=1;i<game.seats;i++){
      const args=i===1 ? start.inviteNext.slice(1,-1) : ["invite","room","--seat",String(i),"--code"]
      const invite=shared??run(cwd,...args)
      assert.equal(invite.seat,dropIn?null:i)
      const guest=await launch(i,invite.joinCode,...invite.next.slice(1))
      assert.equal(guest.contractId,start.contractId)
      pages.push(guest)
    }
    const html=readFileSync(join(cwd,"arena/client.html"),"utf8")
    for(const page of pages){
      const response=await fetch(new URL(page.client).origin,{signal:AbortSignal.timeout(5000)})
      assert.ok(response.ok)
      assert.equal(await response.text(),html)
    }
    for(const page of pages)clients.push(client(page.client,html))
    await waitFor(()=>clients.every(c=>c.run("ready")))
    stats.seats+=clients.length
    clients.forEach((c,i)=>assert.equal(c.run("seat"),i))
    const cases=JSON.parse(readFileSync(join(cwd,"arena/scenario.json"),"utf8"))
    const rows=browserRows(game,cases)
    for(let number=1;number<=matches;number++){
      if(number>1){
        const command=run(cwd,"room","status","room").rematchNext
        assert.ok(run(cwd,...command.slice(1,-1)).started)
        await waitFor(()=>clients.every(c=>c.run("ready && !state[0] && !sequence && !confirmed")))
        assert.ok(!run(cwd,...command.slice(1,-1)).started)
        clients.forEach((c,i)=>assert.equal(c.run("seat"),i))
      }
      let step=0
      for(const row of rows){
        const expected=row.expect
        const stage=expected[0][2]+256*expected[0][3]
        for(const [i,input] of row.inputs.entries()){
          if(!input.length)continue
          const c=clients[i], index=input[0]-1
          const click="buttons["+index+"]"
          if(c.run(click+".disabled")){
            // The sealed fixture tries to replace an already locked bid.
            assert.equal(game.mode,"sealed")
            assert.equal(c.run("state[4]"),1)
            continue
          }
          const seq=c.run("sequence")
          c.run(click+".onclick()")
          assert.equal(c.run("sequence"),seq+1)
          stats.clicks++
        }
        await waitFor(()=>clients.every(c=>c.run("ready && sequence===confirmed && current>="+stage)))
        for(const [i,c] of clients.entries()){
          assert.deepEqual(Array.from(c.run("state")),expected[i],game.id+" step "+step+" seat "+i)
          const [winner,turn,,,locked]=expected[i]
          const disabled=!!(winner || (locked && !live) || (turn && turn!==i+1))
          assert.ok(c.run("buttons.every(b=>!!b.disabled==="+disabled+")"))
          stats.expectedViews++
        }
        step++
      }
      if(live)await waitFor(()=>clients.every(c=>c.run("matchFinished")))
      for(const c of clients){
        const winner=c.run("state[0]")
        assert.ok(winner)
        assert.equal(c.element("phase").textContent,winner===255?"Draw":winner===254?"Shared victory":"Player "+winner+" wins")
        stats.terminals++
      }
    }
    const status=run(cwd,"room","status","room")
    assert.equal(status.connected,game.seats)
    assert.equal(status.matchFinished,live)
    assert.ok(status.seats.every((s,i)=>s.ack===clients[i].run("sequence") && !s.rejectedClients))
    clients.splice(0).forEach(c=>c.close())
    await stop(actors[0],true)
    const done=JSON.parse((await actors[0].lines.next()).value)
    const replay=run(cwd,"replay","room/match.rbj","--project","arena")
    assert.equal(done.event,"stopped")
    assert.equal(done.journalHash,replay.journalHash)
    assert.equal(replay.matchNumber,matches)
    assert.equal(replay.matchFinished,live)
    assert.equal(replay.accessRecords,game.seats*((dropIn?1:0)+2)+matches-1)
    assert.equal(replay.partyRecords,dropIn?game.seats-1:0)
    assert.equal(replay.ticks,done.ticks)
    stats.replays++
    stats.games++
  }finally{
    clients.forEach(c=>c.close())
    await Promise.allSettled(actors.map(a=>stop(a)))
    rmSync(cwd,{recursive:true,force:true})
  }
}

const catalog=run(process.cwd(),"lab","--list").games
const ids=process.argv.slice(2).filter(x=>x!=="--rematch")
if(!ids.length)ids.push("trump","triangle","claim","dash")
const games=ids[0]==="--all"?catalog:ids.map(id=>catalog.find(g=>g.id===id))
assert.ok(games.every(Boolean),"unknown game")
for(const game of games){
  try{await play(game)}catch(err){console.error("Failed in",game.id);throw err}
}
console.log(JSON.stringify(stats))
