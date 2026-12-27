// Lobby, loadout and ability UI for the optional heroes view.
const roleNames=["Warden","Field medic","Striker"]
const powers=["Half damage · 1.5 s","Heal nearby allies · +35","Heavy rounds · 1 s"]
const modeNames=["Slayer","Capture the flag","Payload"]
let choice=0,vote=0,locked=false,lastVote=null,refreshAt=0
const panel=document.createElement("article")
const options=[]
const hint=document.createElement("p")
const action=document.createElement("button")
const powerInfo=document.createElement("span")
document.title="Crossline · Heroes"
document.querySelector("h1").textContent="CROSSLINE / HEROES"
document.querySelector("footer").lastElementChild.replaceWith(powerInfo)
const style=document.createElement("style")
style.textContent=`
article{border:1px solid #2b4052;background:#131f2f;border-radius:12px;padding:18px;margin:12px 0 18px}
article div{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:9px}
article button{position:relative;border:1px solid #354960;background:#1c2e42;color:#e8f3ff;cursor:pointer;
  font:600 15px system-ui;padding:11px 8px;border-radius:7px;white-space:pre-line;line-height:1.7}
article .roles button{padding:14px;text-align:left;color:#b1c7dc;font-size:13px}
article .roles button::first-line{font:800 19px system-ui;color:white}
article button:disabled{cursor:default}
article button:not(:disabled):hover{border-color:#b9ffec}
article button[aria-pressed=true]{background:#16393d;color:#93f3d2;border-color:#66dfbd}
article .lobby-actions{display:flex;align-items:center;gap:14px;margin-top:16px;flex-wrap:wrap}
article .lobby-actions button{background:#83f2ce;color:#0b2629;padding:9px 24px;border:0}
article p{margin:8px 0 10px;font:bold 12px monospace;color:#a4b8d2;letter-spacing:1px}
article .lobby-actions p{margin:0;line-height:1.6;letter-spacing:.25px}
canvas{touch-action:none}
@media(max-width:660px){article{padding:12px}article .roles button{padding:8px;font-size:11px}
article .roles button::first-line{font-size:14px}article .lobby-actions button{width:100%}
article button{font-size:12px}article div{gap:6px}}
`
panel.append(style)
for(const [row,labels] of [roleNames,modeNames].entries()){
  const line=document.createElement("div")
  line.className=row?"modes":"roles"
  const title=document.createElement("p")
  title.textContent=row?"02   VOTE FOR A MODE":"01   CHOOSE A ROLE"
  labels.forEach((text,i)=>{
    const b=document.createElement("button")
    b.textContent=row?text:text+"\n"+powers[i]
    b.onclick=()=>{if(!locked){if(row)vote=i;else choice=i}}
    options.push(b)
    line.append(b)
  })
  panel.append(title,line)
}
action.onclick=()=>{locked=!locked;action.blur?.()}
const actions=document.createElement("div")
actions.className="lobby-actions"
hint.setAttribute("aria-live","polite")
actions.append(action,hint)
panel.append(actions)
document.querySelector("nav").before(panel)
panel.hidden=true
controls.push("KeyE")
let mouseTurn=0
canvas.onclick=()=>{if(roster?.phase===1)canvas.requestPointerLock?.()?.catch?.(()=>{})}
canvas.onmousemove=e=>{
  if(document.pointerLockElement===canvas)mouseTurn=Math.max(-144,Math.min(144,mouseTurn+e.movementX))
}
canvas.onmousedown=e=>{if(e.button===0&&document.pointerLockElement===canvas)keys.add("Space")}
onmouseup=()=>keys.delete("Space")
document.onpointerlockchange=()=>{mouseTurn=0;keys.delete("Space")}
function aimInput(bits){
  const step=12*30/settings.hz
  if(document.pointerLockElement!==canvas||Math.abs(mouseTurn)<step/2)return bits
  const right=mouseTurn>0
  mouseTurn+=right?-step:step
  return (bits&~12)|(right?8:4)
}
function readRoster(bytes,word,first){
  const phase=bytes[177], count=bytes[178], round=word(179), mask=word(181)
  const online=word(231), minimum=bytes[233]
  const roles=bytes.slice(183,195), cooldown=bytes.slice(195,207), active=bytes.slice(207,219)
  const votes=bytes.slice(219,231)
  if(first || (phase===2 && roster?.phase===1)){
    lastVote=null
    choice=roles[seat]
    vote=votes[seat]
    locked=!!(mask&(1<<seat))
  }
  if(phase===1)locked=false
  panel.hidden=phase===1
  if(phase!==1){
    const total=roles.reduce((n,_,i)=>n+((mask>>i)&1),0)
    if(document.pointerLockElement===canvas)document.exitPointerLock?.()
    // The join baseline can precede the server's first presence sample.
    const people=roles.reduce((n,_,i)=>n+(((online|(1<<seat))>>i)&1),0)
    const progress=minimum===1?"Bots fill open seats":total+" of "+minimum+" ready"
    const message=people+" online  ·  "+progress+(count?"  ·  Starts in "+Math.ceil(count/30)+"s":"")
    if(hint.textContent!==message)hint.textContent=message
    options.forEach((b,i)=>{
      const id=i%3
      const tally=votes.reduce((n,x,j)=>n+(x===id&&!!(mask&(1<<j))),0)
      b.setAttribute("aria-pressed",String((i<3?choice:vote)===id))
      b.disabled=locked
      if(i>=3)b.textContent=modeNames[id]+" · "+tally
    })
    action.textContent=locked?"Cancel ready":phase===2?"Ready for rematch":"Ready to play"
    action.style.background=locked?"#e5c490":"#83f2ce"
  }
  const cd=cooldown[seat]
  powerInfo.textContent=roleNames[roles[seat]]+"   /   E   "+(cd?(cd/30).toFixed(1)+"s":powers[roles[seat]])
  return {phase,round,roles,cooldown,active,mask,online,minimum}
}
function lobbyIntent(life){
  // An unlocked choice is persistent. A ready vote needs periodic renewal.
  const value=life*32+choice*8+vote*2+Number(locked)
  if(value===lastVote && (!locked || performance.now()<refreshAt))return
  if(send([0,life&255,life>>8,choice,vote,+locked])!==undefined){
    lastVote=value
    // Renew at one second on the three-second lease.
    refreshAt=performance.now()+1000
  }
}
function heroIntent(bits,life){
  return [bits,life&255,life>>8,choice,vote,0]
}
function drawHeroHud(poses,p,camera){
  if(roster.phase!==1)return
  for(let i=0;i<poses.length;i++){
    if(i===seat||!poses[i].hp)continue
    if(Math.hypot(poses[i].x-p.x,poses[i].y-p.y)>520)continue
    const name=roleNames[roster.roles[i]]
    marker(p,poses[i],camera,roster.active[i]?"#83f2ce":colors[i%2],name)
  }
  const role=roster.roles[seat]
  rect("#0c131de6",24,451,260,66)
  rect("#83f2ce",38,499,232*(1-roster.cooldown[seat]/150),5)
  ctx.fillStyle="#fff";ctx.font="bold 18px monospace";ctx.textAlign="left"
  ctx.fillText(roleNames[role]+" / "+(roster.active[seat]?"ACTIVE":"E"),38,484)
}

function polygon(color,...points){
  ctx.fillStyle=color
  ctx.beginPath()
  ctx.moveTo(points[0],points[1])
  for(let i=2;i<points.length;i+=2)ctx.lineTo(points[i],points[i+1])
  ctx.fill()
}
function drawRange(p,{dx,dy}){
  // Project painted floor lines. Clip to the near plane before division.
  function strip(x,y,a,b,color){
    const u=x-p.x,v=y-p.y,w=a-p.x,h=b-p.y
    const z1=dx*u+dy*v,z2=dx*w+dy*h
    if(z1<1&&z2<1)return
    const l=Math.max(1,z1),r=Math.max(1,z2)
    const t=z1<1?(1-z1)/(z2-z1):0, f=z2<1?(1-z2)/(z1-z2):0
    const left=480+560*(dx*(v+(h-v)*t)-dy*(u+(w-u)*t))/l
    const right=480+560*(dx*(h+(v-h)*f)-dy*(w+(u-w)*f))/r
    ctx.strokeStyle=color;ctx.lineWidth=1
    ctx.beginPath();ctx.moveTo(left,270+39200/l);ctx.lineTo(right,270+39200/r);ctx.stroke()
  }
  for(let j=0;j<=1000;j+=100){
    strip(0,j,1000,j,"#59778c")
    strip(j,0,j,1000,j,j===500?"#83f2ce":"#59778c")
  }
  for(const x of [90,110,890,910])strip(x,20,x,980,x<500?colors[0]:colors[1])
  for(let j=0;j<1000;j+=50){
    strip(j,487,j+25,487,"#d6e6ea")
    strip(j,513,j+25,513,"#d6e6ea")
  }
}
function drawSuit(p,q,{dx,dy},id){
  const a=q.x-p.x,b=q.y-p.y,z=dx*a+dy*b
  if(z<=0)return
  const k=560/Math.max(z,30), x=480+k*(dx*b-dy*a)
  if(x+k*60<0||x-k*60>960)return
  const role=roster.roles[id], active=roster.active[id], color=colors[id%2]
  const ink="#142235", rim="#d6edf6", dim=id%2?"#b76025":"#2470ad"
  const box=(c,l,t,w,h)=>rect(c,x+k*l,270+k*t,k*w,k*h)
  box("#12223677",-35,64,70,9)
  // Boots, hip plates and jointed leg silhouettes.
  for(const d of [-1,1]){
    const l=d*13-8
    box(ink,l,19,16,48);box(dim,l,28,16,12);box("#293950",l,44,15,16)
    box(ink,l-2,60,20,9);box(color,l+2,43,12,3)
  }
  box(ink,-22,-26,44,54);box(dim,-18,-22,36,38)
  box(color,-18,-23,36,24);box(ink,-18,13,36,5)
  if(role===0){
    box(ink,-31,-29,62,21);box(color,-29,-26,58,13)
    box(rim,-14,-9,28,8);box(ink,-11,-7,22,4)
    box(active?"#84ffe0":"#345371",-30,-6,18,33)
    box(rim,-30,-6,3,33)
    if(active){box("#83f2ce66",-36,-63,72,120);box("#afffea",-36,-63,72,4)}
  }else if(role===1){
    box(rim,-25,-23,50,12);box("#fff",-10,-13,20,20)
    box("#008a6b",-7,-5,14,4);box("#008a6b",-2,-10,4,14)
    box(active?"#88f5c2":dim,-26,-9,8,28)
  }else{
    box(color,-26,-24,12,24);box(ink,-24,-22,7,10)
    for(let j=0;j<3;j++)box(rim,-13+j*7,-10,4,8)
    box(ink,17,-56,5,40);box(color,17,-58,5,9)
  }
  box(ink,-16,-56,32,28);box(role===1?rim:color,-14,-54,28,18)
  box(ink,-13,-47,26,9);box(active?"#72ffd8":"#ddf8ff",-10,-46,20,3)
  box(dim,-8,-35,16,6)
  box(ink,12,-13,14,30);box("#3a4a59",10,-11,18,13);box(ink,14,-9,10,9)
  if(q.cd>=9)box("#fff9ad",11,-14,16,17)
  box(ink,-31,-73,62,7);box("#eef8ff",-30,-72,q.hp*.6,5)
}
function drawBlaster(p){
  const h=p.cd*2, color=colors[seat%2],accent=roster.active[seat]?"#83f2ce":color
  if(p.cd>=9)polygon("#fff5a9",490,385,474,324,490,337,502,293,514,338,539,329,513,389)
  polygon("#0d1928",406,540,462,387+h,544,387+h,661,540)
  polygon("#6e879a",431,540,471,390+h,534,390+h,592,540)
  polygon("#394e63",592,540,534,390+h,547,396+h,655,540)
  polygon("#21344a",456,540,487,396+h,518,396+h,554,540)
  polygon(accent,478,540,497,403+h,507,403+h,528,540)
  rect("#0b1927",470,368+h,64,40)
  rect("#507085",475,372+h,54,31)
  rect("#172f43",480,377+h,44,21)
  rect(accent,489,385+h,26,4)
  for(let i=0;i<4;i++)rect("#102131",562+i*12,448+h+i*14,20,5)
  rect("#102231",617,500,64,40);rect(accent,628,509,39,7)
  rect("#fff",468,269,9,2);rect("#fff",483,269,9,2)
  rect("#fff",479,258,2,9);rect("#fff",479,273,2,9)
}
