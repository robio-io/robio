// SPDX-License-Identifier: MPL-2.0
// Filter the wire fixtures down to actions a player can take with the UI.
export function browserRows(game,cases){
  const live=game.mode==="live"
  // The direct runner also tries malformed bytes, stale stamps, out-of-turn
  // input and post-game input. Generated buttons cannot send those frames.
  const playable=cases.slice(live?1:game.mode==="turn"?5:4,-1)
  if(game.id==="claim"){
    // The first test case is an atomic three-way contest. Independent
    // clients can arrive on different steps. Play the same claims in order.
    const row=(stage,inputs,board,win=0)=>({inputs:inputs.map(x=>x?[x]:[]),
      expect:Array.from({length:game.seats},()=>[win,0,stage,0,0,...board])})
    playable.splice(0,playable.length,
      row(1,[3,0,0],[0,0,1]),row(1,[0,3,0],[0,0,1]),row(2,[0,0,1],[3,0,1]),
      row(2,[0,1,0],[3,0,1]),row(3,[0,0,2],[3,3,1],3))
  }
  return [cases[0],...playable]
}
