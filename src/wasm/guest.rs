// SPDX-License-Identifier: MPL-2.0
// Appended to the generated robio module by the managed compiler. This code
// runs in the guest. The adapter independently checks all guest-supplied data.
thread_local! {
    static EXCHANGE: std::cell::RefCell<Vec<u8>> = std::cell::RefCell::new(vec![0; SEATS * 8194]);
}

#[unsafe(no_mangle)]
pub extern "C" fn robio_init(seats: u32, hz: u32, _fill: u32) -> *mut u8 {
    assert_eq!(seats as usize, SEATS);
    assert_eq!(hz, TICK_HZ);
    EXCHANGE.with_borrow_mut(|buf| {
        buf[..32].copy_from_slice(CONTRACT_ID.as_bytes());
        buf.as_mut_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn robio_bot(tick: u32, seat: u32) -> usize {
    let Some(action) = strategy(tick, seat as usize) else {
        return 0;
    };
    let bytes = action.encode().expect("invalid bot command");
    EXCHANGE.with_borrow_mut(|buf| buf[..bytes.len()].copy_from_slice(&bytes));
    bytes.len()
}

#[unsafe(no_mangle)]
pub extern "C" fn robio_step(tick: u32) -> usize {
    EXCHANGE.with_borrow_mut(|buf| {
        let mut at = 0;
        let mut seats = Vec::with_capacity(SEATS);
        for _ in 0..SEATS {
            let controller = match buf[at] {
                0 => Controller::Vacant,
                1 => Controller::Human,
                2 => Controller::Bot,
                _ => panic!("invalid controller"),
            };
            let timing = buf[at + 1..at + 4].try_into().unwrap();
            let size = u16::from_le_bytes([buf[at + 4], buf[at + 5]]) as usize;
            at += 6;
            let input = (size != 0).then(|| Input::decode(&buf[at..at + size]).unwrap());
            seats.push(Seat {
                controller,
                timing,
                input,
            });
            at += size;
        }
        let views = crate::step(tick, &seats);
        assert_eq!(views.len(), SEATS);
        at = 0;
        for view in views {
            let bytes = view.encode().expect("invalid view");
            buf[at..at + 2].copy_from_slice(&(bytes.len() as u16).to_le_bytes());
            at += 2;
            buf[at..at + bytes.len()].copy_from_slice(&bytes);
            at += bytes.len();
        }
        at
    })
}
