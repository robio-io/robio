// SPDX-License-Identifier: MIT-0
// Robio supplies the typed module in the private build directory.
mod robio;
use robio::{Controller, Input, InputRow, SEATS, Seat, TICK_HZ, View};
use std::cell::RefCell;

struct Player {
    weapon: u8,
    ammo: [u8; 2],
    jump: u8,
}
thread_local! {
    static PLAYERS: RefCell<Vec<Player>> = RefCell::new((0..SEATS).map(|i| Player {
        weapon: 1, ammo: [30, 8 + i as u8], jump: 0,
    }).collect());
}

// The host calls strategy only for eligible seats. Strategies return the
// same Input a human would send. They have no separate movement path.
fn bot(tick: u32, id: usize) -> Option<Input> {
    let phase = (tick + id as u32 * 7) % TICK_HZ;
    (phase == 0).then(|| Input {
        f_buttons: 2,
        rows: vec![InputRow { f_weapon: 2 }],
    })
}

fn step(_tick: u32, seats: &[Seat]) -> Vec<View> {
    PLAYERS.with_borrow_mut(|players| {
        for (seat, player) in seats.iter().zip(&mut *players) {
            player.jump = player.jump.saturating_sub(1);
            let Some(input) = &seat.input else { continue };
            if let Some(row) = input.rows.first() {
                player.weapon = row.f_weapon;
            }
            if input.f_buttons & 1 != 0 {
                let ammo = &mut player.ammo[usize::from(player.weapon - 1)];
                *ammo = ammo.saturating_sub(1);
            }
            if input.f_buttons & 2 != 0 && player.jump == 0 {
                player.jump = (TICK_HZ / 2) as u8;
            }
        }
        let jump = std::array::from_fn(|i| players[i].jump);
        let control = std::array::from_fn(|i| match seats[i].controller {
            Controller::Vacant => 0,
            Controller::Human => 1,
            Controller::Bot => 2,
        });
        players
            .iter()
            .enumerate()
            .map(|(id, player)| View {
                f_owner: id as u8,
                f_weapon: player.weapon,
                f_ammo: player.ammo,
                f_jump: jump,
                f_control: control,
            })
            .collect()
    })
}
