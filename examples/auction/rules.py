# SPDX-License-Identifier: MIT-0
"""Sealed auction. Only the winning price becomes public. Ties go to seat zero."""
SEATS, PROTOCOL = 2, 1
balance = [7, 9]
offers = [0, 0]
winner = price = 0
CHECKPOINT_FIELDS = ["balance", "offers", "winner", "price"]


def step(tick, commands):
    global winner, price
    for i, cmd in enumerate(commands):
        if not offers[i] and len(cmd) == 1 and 0 < cmd[0] <= balance[i]:
            offers[i] = cmd[0]
    if not winner and all(offers):
        price = max(offers)
        winner = offers.index(price)+1
        balance[winner-1] -= price
    return [bytes([balance[i], offers[i], winner, price]) for i in range(SEATS)]
