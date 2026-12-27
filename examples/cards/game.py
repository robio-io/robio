# Three simultaneous blind bids. A card can only be used once.
hands = [[1, 4, 6], [2, 3, 5]]
bids = [0, 0]
last = [0, 0]
score = [0, 0]
round_id = 1


def step(tick, commands):
    global round_id
    for seat, command in enumerate(commands):
        if len(command) != 2 or command[0] != round_id or bids[seat]:
            continue
        card = command[1]
        if card in hands[seat]:
            bids[seat] = card
            hands[seat].remove(card)
    if all(bids):
        score[int(bids[1] > bids[0])] += 1
        last[:] = bids
        bids[:] = [0, 0]
        round_id += 1
    # Only the owner receives their remaining cards and unexposed bid.
    return [bytes([round_id, *score, *last, bids[i], *hands[i]]) for i in range(2)]

# Mutable state needed to continue from a private host checkpoint.
CHECKPOINT_FIELDS = "hands bids last score round_id".split()
