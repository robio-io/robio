# SPDX-License-Identifier: MIT-0
# Each marked block is a standalone rule module embedded by robio init.

# @reactor|Reactor|3|sealed|4|Set independent cooling valves. Hit exactly 8 before three misses.|Coolant,Attempts
# > - | 0 0 3
# > 1 3 1 | 0 5 2
# > 3 4 1 | 254 8 1
board = [0,3]
def play(m):
    board[:] = [sum(m),board[1]-1]
    if board[0] == 8:
        return 254
    if not board[1]:
        return 255


# @handoff|Handoff|3|open|3|Pass the beacon to a new teammate by number. Once everyone has held it, return it to player 1.|Owner,Seen mask
# > - | 0 1 1
# ? 0 3 0 | 0 1 1
# > 3 0 0 | 0 3 5
# > 0 0 2 | 0 2 7
# > 0 1 0 | 254 1 7
board = [1,1]
def play(m):
    n = m[board[0]-1]
    if not n or (board[1] & (1<<(n-1)) and (board[1],n) != (7,1)):
        return -1
    board[0] = n
    board[1] |= 1<<(n-1)
    if n == 1:
        return 254


# @rescue|Rescue|2|open|2|Player 1 clears rubble with 1. Player 2 carries the survivor through with 2. Other actions waste oxygen.|Rubble,Oxygen,Saved
# > - | 0 2 4 0
# > 0 2 | 0 2 3 0
# > 1 0 | 0 1 2 0
# > 1 0 | 0 0 1 0
# > 0 2 | 254 0 0 1
board = [2,4,0]
def play(m):
    board[1] -= 1
    board[0] = max(0,board[0]-(m[0]==1))
    if not board[0] and m[1] == 2:
        board[2] = 1
        return 254
    if not board[1]:
        return 255


# @echo|Echo|2|turn|4|Repeat each other’s private hint. Player 1 sees what player 2 must enter and vice versa. Coordinate before acting.|Hint,Correct
# > - | 0 2 0 | 0 4 0
# > 4 | 0 2 1 | 0 4 1
# > 2 | 254 2 2 | 254 4 2
hints = [2,4]
CHECKPOINT_FIELDS = "winner stage pending hints".split()
def view(i):
    return [hints[i],stage if winner != 255 else stage-1]
def play(m):
    if m[stage] != hints[1-stage]:
        return 255
    if stage:
        return 254


# @airlock|Airlock|2|open|2|Each operator toggles their door with 1 or waits with 2. Open the inner door, seal it and open the outer door. Never open both.|Inner,Outer,Inside
# > - | 0 0 0 0
# > 1 0 | 0 1 0 1
# > 1 0 | 0 0 0 1
# > 0 1 | 254 0 1 1
board = [0]*3
def play(m):
    for i in range(2):
        board[i] ^= int(m[i]==1)
    board[2] |= board[0]
    if board[1]:
        return 254 if board[:3] == [0,1,1] else 255


# @balance|Balance|2|sealed|3|Raise both sides of a platform. Tilt over one ends the run. Finish level at height 5 or above.|Left,Right
# > - | 0 0 0
# > 2 3 | 0 2 3
# > 3 2 | 254 5 5
board = [0,0]
def play(m):
    board[:] = [x+y for x,y in zip(board,m)]
    if abs(board[0]-board[1]) > 1 or max(board) > 250:
        return 255
    if board[0] == board[1] >= 5:
        return 254


# @forest|Forest|3|sealed|3|Assign one action each for planting, watering and pruning. Grow two trees before drought.|Trees,Water
# > - | 0 0 3
# > 1 2 3 | 0 1 2
# > 2 2 2 | 0 1 1
# > 3 2 1 | 254 2 0
board = [0,3]
def play(m):
    board[0] += len(set(m)) == 3
    board[1] -= 1
    if board[0] == 2:
        return 254
    if not board[1]:
        return 255


# @lifeline|Lifeline|2|turn|2|Spend one of your hearts to revive a teammate with 1. Use 2 to climb together when both alive.|Hearts A,Hearts B,Climbed
# > - | 0 3 0 0
# ? 2 | 0 3 0 0
# > 1 | 0 2 1 0
# > 2 | 254 2 1 1
board = [3,0,0]
def play(m):
    i = stage%2
    if m[i] == 1 and board[i]>1 and not board[1-i]:
        board[i] -= 1
        board[1-i] = 1
    elif m[i] == 2 and all(board[:2]):
        board[2] = 1
        return 254
    else:
        return -1


# @lockstep|Lockstep|2|sealed|3|Enter the rhythm 1, 3, 2 together. A mismatch resets the sequence.|Progress,Next
# > - | 0 0 1
# > 1 1 | 0 1 3
# > 2 3 | 0 0 1
# > 1 1 | 0 1 3
# > 3 3 | 0 2 2
# > 2 2 | 254 3 0
board = [0,1]
def play(m):
    board[0] = board[0]+1 if m == [board[1]]*2 else 0
    board[1] = [1,3,2,0][board[0]]
    if board[0] == 3:
        return 254


# @load-share|Load Share|3|open|3|Push a crate. Each teammate can spend strength once. Coordinate to reach six.|Remaining,Used mask
# > - | 0 6 0
# > 0 2 0 | 0 4 2
# ? 0 3 0 | 0 4 2
# > 1 0 0 | 0 3 3
# > 0 0 3 | 254 0 7
board = [6,0]
def play(m):
    before = board[1]
    for i,n in enumerate(m):
        if n and not board[1]&(1<<i):
            board[0] = max(0,board[0]-n)
            board[1] |= 1<<i
    if before == board[1]:
        return -1
    if not board[0]:
        return 254
    if board[1] == 7:
        return 255
