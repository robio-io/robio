function rect(color,x,y,w,h){ctx.fillStyle=color;ctx.fillRect(x,y,w,h)}
function arena(p) {
  const angle = p.heading*Math.PI/180, dx=Math.cos(angle), dy=Math.sin(angle)
  rect("#b4dbec",0,0,960,270)
  rect("#354859",0,270,960,270)
  // Camera-plane rays intersect the four fixed arena walls.
  for(let i=0;i<960;i+=2) {
    const t=(i-480)/560, x=dx-dy*t, y=dy+dx*t
    const tx=((x>0?1000:0)-p.x)/x, ty=((y>0?1000:0)-p.y)/y
    const z=Math.min(tx,ty), h=560*70/z
    const u=tx<ty ? p.y+y*z : p.x+x*z
    rect(u%100<3?"#233947":tx<ty?"#4c6376":"#647e90",i,270-h,2,2*h)
    rect("#80dec6",i,270-h,2,h*.07)
    rect("#293846",i,270+h*.68,2,h*.32)
  }
  return {dx,dy}
}
function avatar(p,q,{dx,dy},color="#f15d45") {
  const a=q.x-p.x, b=q.y-p.y, z=dx*a+dy*b
  if(z>0 && q.hp) {
    const scale=560/Math.max(z,30), x=480+scale*(dx*b-dy*a)
    rect("#242e3e",x-scale*24,270,scale*48,scale*70)
    rect(color,x-scale*30,270-scale*31,scale*60,scale*64)
    rect("#ffae73",x-scale*18,270-scale*57,scale*36,scale*26)
    rect("#222e40",x-scale*18,270-scale*51,scale*36,scale*12)
    rect("#faf4dc",x-scale*30,270-scale*70,scale*.6*q.hp,scale*4)
  }
}
function weapon(p){
  rect("#151e29",426,426+p.cd*2,108,130)
  rect("#637484",447,406+p.cd*2,66,134)
  rect("#ffde84",475,414+p.cd*2,10,9)
  rect("#fff",469,269,22,2);rect("#fff",479,259,2,22)
  if(!p.hp){
    rect("#161924cd",0,0,960,540)
    ctx.fillStyle="white";ctx.font="bold 32px system-ui";ctx.textAlign="center"
    ctx.fillText("Respawning…",480,270)
  }
}
