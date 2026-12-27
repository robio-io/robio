# SPDX-License-Identifier: MIT-0
"""Two players approach a breakable gate from opposite ends of a corridor."""
SEATS, PROTOCOL = 2, 2
position = [1, 5]
gate = True
owner = None
experience = [0, 0]
revision = [0, 0]
CHECKPOINT_FIELDS = ["position", "gate", "owner", "experience", "revision"]


def view(i):
    # 2 means outside interest. Never cache a previously visible gate or rival.
    x, rival = position[i], position[1-i]
    return bytes([revision[i], x, gate if abs(x-3) <= 1 else 2,
                  rival if abs(x-rival) <= 1 else 0, owner == i, experience[i]])


def step(tick, commands, timing):
    global gate, owner
    # Resolve in seat order. A transfer cannot be forwarded on the same step.
    original = owner
    for i, cmd in enumerate(commands):
        if len(cmd) != 2 or cmd[0] != revision[i] or revision[i] == 255:
            continue
        action = cmd[1]
        x = position[i]
        if action in (1, 2):
            target = x + (1 if i == 0 else -1) * (1 if action == 1 else -1)
            if not 1 <= target <= 5 or (gate and target == 3):
                continue
            position[i] = target
        elif action == 3 and gate and abs(x-3) == 1:
            gate, owner = False, i
            experience[i] += 1
        elif action == 4 and original == owner == i and abs(x-position[1-i]) <= 1 and revision[1-i] < 255:
            owner = 1-i
            revision[owner] += 1  # invalidate actions prepared before receiving the item
        else:
            continue
        revision[i] += 1
    return [view(i) for i in range(SEATS)]
