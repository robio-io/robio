// WebSocket transport. No package imports or engine dependencies.
const hosted = location.protocol === "https:"
const robioRoomHost = location.host // robio:room-host-v1
const [port, secret] = location.hash.slice(1).split(":")
let room = secret || history.state?.room
let browserGuest = null
const statusLine = document.querySelector("#status")
const unhex = text => Uint8Array.from(text.match(/../g), b => parseInt(b, 16))
const robioFlags = globalThis.ROBIO_FLAGS ?? 7
let matchFinished=false
const robioContractId = globalThis.ROBIO_CONTRACT_ID ?? ""
const robioContract = /^[0-9a-f]{32}$/i.test(robioContractId) ? unhex(robioContractId) : null
let seat, state, socket, sequence, settings, ready = false, revisionSeen = 0, confirmed = 0, retries = 0
let waitingForAck=false, watchIntent
let ticket = room && history.state?.room === room ? history.state.ticket : null
let joinAttempt = room && history.state?.room === room ? history.state.attempt : null
function saveJoin() {
  if (browserGuest) return browserGuest.save(ticket,joinAttempt)
  // Keep the previous ticket and the same random secret until Welcome.
  // A transient storage error still allows an in-memory reconnect.
  try {
    history.replaceState({room,ticket,attempt:joinAttempt}, "", hosted ? location.pathname : location.href)
  } catch {}
}
function send(bytes, display) {
  if (bytes.length<1 || bytes.length>512 || display && protocol!==2) return
  if (!ready || matchFinished || sequence>=0xffffffff || socket.readyState !== WebSocket.OPEN || socket.bufferedAmount > 4096) return
  // A writable TCP socket says nothing about authoritative progress. Refuse
  // new speculative commands until the cumulative ACK frees a slot.
  if(protocol===2){
    const outstanding=sequence-confirmed, limit=settings.hz+2
    waitingForAck=outstanding>=limit || (waitingForAck && outstanding>Math.floor(limit/2))
    if(waitingForAck)return
  }
  const offset = display ? 11 : 5
  const data = new Uint8Array(offset + bytes.length)
  data[0] = display ? 6 : 5
  if (display) {
    new DataView(data.buffer).setUint32(5,display.left,true)
    data[9] = display.span
    data[10] = display.fraction
  }
  new DataView(data.buffer).setUint32(1, ++sequence, true)
  data.set(bytes, offset)
  socket.send(data)
  // Quiet v1 turns have no ticking clock. Only a pending command requires
  // a snapshot. More commands or unrelated views must not defer its deadline.
  if (robioContract && sequence === confirmed + 1) watchIntent()
  return sequence
}
function connect() {
  if (browserGuest?.stopped) return
  let welcomed=false, savingWelcome=false, switching=false
  statusLine.textContent = retries>2?"Reconnecting · check the address and invitation":"Connecting…"
  const endpoint = location.protocol === "file:" ? "ws://127.0.0.1:"+port :
    (hosted ? "wss://" : "ws://")+robioRoomHost
  socket = new WebSocket(endpoint+"/play")
  socket.binaryType = "arraybuffer"
  // A half-open TCP connection may not signal closure during the recovery
  // window. Detach the old callbacks before scheduling another attempt.
  const link = socket
  let lastProgress, lastAck, deadline
  function checkProgress() {
    if (socket !== link || !link.onclose) return
    if (ready) {
      if (protocol === 1 && sequence === confirmed) return
      // Independent directions can fail. An advancing v2 tick does not
      // establish that any of the player's commands reached the host.
      const progress = protocol === 1 ? lastAck :
        sequence > confirmed ? Math.min(lastProgress, lastAck) : lastProgress
      const remaining = 8000 - (performance.now() - progress)
      if (remaining > 0) {
        deadline = setTimeout(checkProgress, remaining)
        return
      }
    }
    const retry = link.onclose
    link.onopen = link.onmessage = link.onclose = null
    link.close()
    retry()
  }
  watchIntent = () => {
    lastAck = performance.now()
    if (protocol === 1) deadline = setTimeout(checkProgress, 8000)
  }
  if (robioContract) deadline = setTimeout(checkProgress, 8000)
  const clearDeadline = () => { if (deadline !== undefined) clearTimeout(deadline) }
  async function persist() {
    try {
      await saveJoin()
      return socket===link && !browserGuest.stopped && link.readyState===WebSocket.OPEN && !!link.onclose
    } catch {
      browserGuest.stop(browserGuest.local ?
        "Cannot save this player. Allow browser storage and reopen the local game." :
        "Cannot save your seat. Check browser storage, then reopen this invitation.")
      return false
    }
  }
  socket.onopen = async () => {
    if (robioContract) {
      if (!joinAttempt) {
        joinAttempt = Array.from(crypto.getRandomValues(new Uint8Array(16)))
        if (browserGuest) {
          if (!await persist()) return
        } else saveJoin()
      }
      socket.send(Uint8Array.of(11, protocol, ...unhex(room), robioFlags, ...robioContract, ...joinAttempt, ...(ticket || [])))
    } else {
      socket.send(Uint8Array.of(1, protocol, ...unhex(room), ...(ticket || []), 1))
    }
  }
  socket.onclose = () => {
    clearDeadline()
    ready = false
    statusLine.textContent = retries>2?"Disconnected · check the address and invitation":"Disconnected · retrying…"
    const delay=Math.min(12000,800*2**Math.min(retries++,4))
    setTimeout(browserGuest ? browserGuest.reconnect : connect,delay+Math.random()*150)
  }
  function confirmWelcome() {
    savingWelcome=false
    if (robioContract) link.send(Uint8Array.of(12, ...ticket.slice(1)))
    statusLine.textContent = "Synchronizing…"
  }
  socket.onmessage = event => {
    if (savingWelcome) return link.close()
    const msg = new Uint8Array(event.data)
    if (msg[0] === 10 || (msg[0] === 2 && robioContract &&
        (msg.length !== (protocol===2 ? 48 : 38) || !robioContract.every((b,i)=>b===msg[msg.length-16+i])))) {
      ready = false
      statusLine.textContent = "Incompatible game version. Get the matching client from the host."
      clearDeadline()
      socket.onclose = null
      if (browserGuest) browserGuest.stop()
      else socket.close()
      return
    }
    if (msg[0] === 7 || msg[0] === 8) {
      ready = false
      statusLine.textContent = msg[0] === 7 ? "Room full or seat already claimed" :
        browserGuest?.local ? "Local ticket expired. Restart the local game for a fresh room." :
        "Invalid or expired ticket. Ask the host for a new invitation."
      clearDeadline()
      socket.onclose = null
      if (browserGuest) browserGuest.stop()
      return
    }
    if (msg[0] === 2) {
      if (welcomed || msg[1] !== protocol || msg.length !== (protocol===2 ? 32 : 22)+(robioContract?16:0) || msg[protocol===2?31:21] !== (robioContract ? robioFlags : 1) ||
          msg[2]>=msg[3] || msg[3]>128 || msg[4]>128 || (protocol===2 && !msg[4])) return socket.close()
      if((ticket && ticket[0]!==msg[2]) || (browserGuest?.seat!=null && browserGuest.seat!==msg[2]))return socket.close()
      welcomed=true
      seat = msg[2]
      ticket = [seat, ...msg.slice(5,21)]
      if (protocol===2) {
        const u16 = i => new DataView(msg.buffer).getUint16(i,true)
        settings = {hz:msg[4],buffer:u16(21),cap:u16(23),rtt:u16(25),jitter:u16(27),
                    loss:msg[29],reorder:msg[30]}
      }
      joinAttempt = null
      if (browserGuest) {
        savingWelcome=true
        persist().then(ok=>{if (ok) confirmWelcome()})
      } else {
        saveJoin()
        confirmWelcome()
      }
      return
    }
    if (msg[0]===18) {
      if (!robioContract || !(robioFlags&8) || protocol!==2 || !ready || !welcomed || msg.length!==9) return link.close()
      const data=new DataView(msg.buffer)
      if (data.getUint32(1,true)!==revisionSeen || data.getUint32(5,true)!==confirmed) return link.close()
      lastProgress=performance.now()
      if (!matchFinished) {
        matchFinished=true
        // Commands queued past the final commit have no game outcome.
        sequence=confirmed
        waitingForAck=false
        statusLine.textContent="Match finished  /  Player "+(seat+1)
        draw(state,revisionSeen,confirmed,true)
      }
      return
    }
    if (msg[0]===16) {
      if (!robioContract || !ready || !welcomed || msg.length!==18 || msg[1]<2) return link.close()
      // Pause sends until the new Full. Bytes already queued on this socket
      // precede the receipt and will be discarded by the server.
      ready=false
      switching=true
      matchFinished=false
      statusLine.textContent="Starting match "+msg[1]+"…"
      clearDeadline()
      deadline=setTimeout(checkProgress,8000)
      msg[0]=17
      link.send(msg)
      return
    }
    if ((ready && matchFinished) || msg.length<9 || msg.length>8201 || !welcomed) return socket.close()
    const data = new DataView(msg.buffer)
    const tick=data.getUint32(1,true), ack=data.getUint32(5,true)
    if (switching && (msg[0]!==3 || ack!==0)) return link.close()
    switching=false
    if (ready && (tick<revisionSeen || ack<confirmed || ack>sequence)) return socket.close()
    if (msg[0] === 3) {
      state = msg.slice(9)
    } else if (msg[0] === 4 && ready) {
      let at = 9 + Math.ceil(state.length / 8)
      if (at>msg.length || (state.length%8 && msg[at-1]>>(state.length%8))) return socket.close()
      const next=state.slice()
      // Each set bit consumes exactly one replacement, least significant first.
      const maskEnd=at
      for(let i=9; i<maskEnd; ++i){
        for(let bits=msg[i]; bits; bits&=bits-1){
          const bit=31-Math.clz32(bits & -bits)
          next[(i-9)*8+bit]=msg[at++]
        }
      }
      if (at!==msg.length) return socket.close()
      state=next
    } else if(msg[0]===9 && ready){
      if((msg.length-9)%3)return socket.close()
      const next=state.slice()
      let cursor=0
      for(let at=9;at<msg.length;at+=3){
        const index=data.getUint16(at,true)
        if(index<cursor || index>=state.length)return socket.close()
        next[index]=msg[at+2]
        cursor=index+1
      }
      state=next
    } else return socket.close()
    const first = !ready
    if (robioContract) {
      const tickAdvanced = protocol === 2 && (first || tick > revisionSeen)
      const ackAdvanced = !first && ack > confirmed
      if (tickAdvanced || ackAdvanced) {
        const now = performance.now()
        if (tickAdvanced) lastProgress = now
        if (ackAdvanced) {
          if (protocol === 1 && ack === sequence) clearDeadline()
          lastAck = now
        }
      }
    }
    revisionSeen=tick;confirmed=ack;retries=0
    if (first) {
      if (protocol !== 2) clearDeadline()
      matchFinished=false
      sequence=ack; waitingForAck=false
      statusLine.textContent = "Online  /  Player " + (seat + 1)
    }
    ready = true
    draw(state,tick,ack,first)
  }
}
// robio:drop-in-v1
// Direct HTTPS drop-in. No group credential goes in a path, query or log.
// The lock spans the entire seat lifetime, including transient disconnects.
async function openGroup(fragment) {
  const parts = /^#drop-in=([0-9a-f]{32})\.([0-9a-f]{32})$/.exec(fragment)
  if (!hosted || !parts || !robioContract || parts[2]!==robioContractId) {
    statusLine.textContent="Invalid group link or game version. Ask the host for a new HTTPS link."
    return
  }
  history.replaceState({robioGroup:fragment},"",location.pathname)
  if (!globalThis.isSecureContext || !navigator.locks || !crypto.subtle) {
    statusLine.textContent="This game needs a trusted HTTPS connection and a browser with Web Locks and Web Crypto."
    return
  }
  const key=unhex(parts[1])
  await openSeat(key,await seatName(key,false),null)
}

// robio:dev-seats-v1
// A single local tester can run several players in one profile. Use separate
// lock slots, not game seat numbers (other profiles can join in any order).
async function openDev(count) {
  const pinned=history.state?.room===room ? history.state.devSlot : undefined
  if (pinned!==undefined && (!Number.isInteger(pinned) || pinned<0 || pinned>=count)) throw Error()
  const key=unhex(room)
  const prefix=await seatName(key,true)+"."
  // Skip busy slots in one query. Only the actual lock can authorize use,
  // including when several new tabs see the same free slot.
  const held=new Set()
  if (pinned===undefined && navigator.locks.query) {
    for (const lock of (await navigator.locks.query()).held) held.add(lock.name)
  }
  for (let slot=pinned??0;slot<count;slot++) {
    if (!held.has(prefix+slot) && await openSeat(key,prefix+slot,slot)) return
    if (pinned!==undefined) break
  }
  statusLine.textContent=pinned===undefined ?
    "All local players are open. Close a game tab and reload to return to it." :
    "This player is open in another tab. Open the original link for a different player."
}

function seatHex(bytes) {
  return Array.from(bytes,b=>b.toString(16).padStart(2,"0")).join("")
}
function seatContext(local) {
  return new TextEncoder().encode((local ? "Robio local player v1 " : "Robio browser guest v1 ")+location.origin)
}
async function seatName(key,local) {
  const prefix=local ? "robio.dev.v1." : "robio.guest.v1."
  return prefix+seatHex(new Uint8Array(await crypto.subtle.digest("SHA-256",
    Uint8Array.of(...seatContext(local),...robioContract,...key))))
}
async function openSeat(key,name,slot) {
  const local=slot!==null
  return navigator.locks.request(name,{ifAvailable:true},async lock=>{
    if (!lock) {
      if (!local) statusLine.textContent="This seat is open in another tab. Close that tab and reload here."
      return false
    }
    if (local) history.replaceState({room,devSlot:slot},"",location.href)
    const material=await crypto.subtle.importKey("raw",key,"HKDF",false,["deriveKey"])
    const info=local ? Uint8Array.of(...seatContext(true),slot) : seatContext(false)
    const cipher=await crypto.subtle.deriveKey({name:"HKDF",hash:"SHA-256",salt:robioContract,info},
      material,{name:"AES-GCM",length:256},false,["encrypt","decrypt"])
    let release, pending, proof=local ? [] : null, prior=Promise.resolve()
    const finished=new Promise(resolve=>{release=resolve})
    const guest = browserGuest = {
      local, stopped:false, seat:null,
      stop(message) {
        if (guest.stopped) return
        guest.stopped=true
        ready=false
        if (message) statusLine.textContent=message
        if (pending) pending.close()
        if (socket) {
          socket.onclose=socket.onopen=socket.onmessage=null
          socket.close()
        }
        release()
      },
      save(current,attempt) {
        // Serialize writes so a stalled old encryption cannot overwrite a
        // newer ticket. No gameplay frames wait on storage.
        const bytes=Uint8Array.of((current?1:0)|(attempt?2:0),...proof,...(current||[]),...(attempt||[]))
        prior=prior.then(async()=>{
          const iv=crypto.getRandomValues(new Uint8Array(12))
          const sealed=new Uint8Array(await crypto.subtle.encrypt({name:"AES-GCM",iv},cipher,bytes))
          if (!guest.stopped) localStorage.setItem(name,seatHex(iv)+seatHex(sealed))
        })
        return prior
      }
    }
    addEventListener("pagehide",()=>guest.stop(),{once:true})
    addEventListener("pageshow",event=>{if(event.persisted)location.reload()})
    try {
      ticket=joinAttempt=null
      const saved=localStorage.getItem(name)
      if (saved!==null) {
        if (!/^[0-9a-f]{58,156}$/.test(saved) || saved.length%2) throw Error()
        const data=unhex(saved)
        const bytes=new Uint8Array(await crypto.subtle.decrypt({name:"AES-GCM",iv:data.slice(0,12)},cipher,data.slice(12)))
        const flags=bytes[0]
        const offset=local ? 1 : 17
        if (flags>3 || (local && !flags) || bytes.length!==offset+(flags&1?17:0)+(flags&2?16:0)) throw Error()
        if (!local) proof=bytes.slice(1,17)
        if (flags&1) ticket=Array.from(bytes.slice(offset,offset+17))
        if (flags&2) joinAttempt=Array.from(bytes.slice(-16))
      }
      if (local) {
        guest.reconnect=connect
        connect()
        await finished
        return true
      }
      function ask(check) {
        return new Promise((resolve,reject)=>{
          const ws=pending=new WebSocket("wss://"+robioRoomHost+"/play")
          ws.binaryType="arraybuffer"
          const timer=setTimeout(()=>{ws.close();reject(Error())},8000)
          ws.onopen=()=>ws.send(Uint8Array.of(15,protocol,...key,...robioContract,check?0:1,...(proof||new Uint8Array(16))))
          ws.onmessage=event=>{
            clearTimeout(timer)
            ws.onclose=null
            ws.close()
            resolve(new Uint8Array(event.data))
          }
          ws.onclose=()=>{clearTimeout(timer);reject(Error())}
        })
      }
      async function reserve() {
        let failures=0
        while (!guest.stopped) {
          statusLine.textContent=failures?"Reconnecting to the group…":"Checking the group invitation…"
          let reply
          try { reply=await ask(!proof || guest.seat!==null) }
          catch {
            if (guest.stopped) return
            if (++failures>=5 && guest.seat===null) return guest.stop("Cannot reach this room. Check the group link and reload.")
            await new Promise(resolve=>setTimeout(resolve,500*2**Math.min(failures-1,4)+Math.random()*200))
            continue
          }
          pending=null
          if (guest.stopped) return
          if (reply[0]!==15) return guest.stop("Unexpected room response. Check the invitation.")
          if (reply.length===2 && reply[1]===0 && !proof) {
            proof=crypto.getRandomValues(new Uint8Array(16))
            await guest.save(null,null)
            continue
          }
          if (reply.length===2) {
            const messages = {
              2:"Room full. Check with the host and reload to try again.",
              3:"Group invitation expired. Ask the host for a new room.",
              4:"Seat released or revoked. Ask the host for a private invitation.",
              5:"Reservation limit reached. Ask the host for a new room.",
              6:"New guests paused. Reload when the host reopens the room."
            }
            return guest.stop(messages[reply[1]] || "Invalid group response.")
          }
          if (reply.length!==27 || reply[1]!==1 || !proof || reply[2]>=128 || (ticket && ticket[0]!==reply[2])) {
            return guest.stop("Unexpected seat assignment. Check your invitation.")
          }
          const assigned=seatHex(reply.slice(3,19))
          if (guest.seat!==null && (reply[2]!==guest.seat || room!==assigned)) {
            return guest.stop("Your assignment changed. Ask the host for a new invitation.")
          }
          guest.seat=reply[2]
          room=assigned
          connect()
          return
        }
      }
      guest.reconnect=()=>reserve().catch(()=>guest.stop("Cannot recover this seat. Reopen your invitation."))
      await reserve()
      await finished
    } finally {
      guest.stop()
    }
  })
}
const devLink = /^#\d+:[0-9a-f]{32}:dev([1-9]\d?|1[01]\d|12[0-8])$/.exec(location.hash)
const groupLink = location.hash.startsWith("#drop-in=") ? location.hash :
  !location.hash && history.state?.robioGroup
if (groupLink) openGroup(groupLink).catch(()=>{
  statusLine.textContent="Cannot recover this seat. Check browser storage and reopen the original link."
})
else if (robioContractId !== "" && !robioContract) statusLine.textContent = "Invalid client contract ID."
else if (devLink && robioContract && location.protocol==="http:" && location.hostname==="127.0.0.1" &&
    globalThis.isSecureContext && navigator.locks && crypto.subtle) {
  openDev(Number(devLink[1])).catch(()=>{
    statusLine.textContent="Cannot recover this local player. Check browser storage or restart the local game."
  })
}
else if (/^[0-9a-f]{32}$/i.test(room || "")) connect()
else statusLine.textContent = "Open the full link from Robio or ask the host for an invitation."
