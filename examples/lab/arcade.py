# SPDX-License-Identifier: MIT-0
# Each marked block is a standalone rule module embedded by robio init.

# @intercept|Intercept|2|live|2|Pilot moves left or right. Defender launches with 1 or waits with 2. Survive three seconds. A crossing counts as a hit.|Pilot,Missile
# > - | 0 5 0
# > 1 1 | 0 4 1
# > 1 0 | 0 3 2
# > 1 0 | 2 2 3
board = [5,0]
def play(m):
    board[0] += (0,-1,1)[m[0]]
    if board[1] or m[1] == 1:
        board[1] += 1
    if board[1] >= board[0]:
        return 2
    if stage == 2:
        return 1


# @fuse|Fuse|2|live|2|Pass the bomb with 1 or hold with 2. The fuse burns even without input. Do not hold it at zero.|Holder,Fuse
# > - | 0 1 4
# > 1 2 | 0 2 3
# > 0 0 | 0 2 2
# > 0 1 | 0 1 1
# > 0 0 | 2 1 0
board = [1,4]
def play(m):
    if m[board[0]-1] == 1:
        board[0] = 3-board[0]
    board[1] -= 1
    if not board[1]:
        return 3-board[0]


# @beacon|Beacon|2|live|2|Stand on the beacon with 1 or leave with 2. Contested seconds award nothing. Hold for two points.|A,B,Contested
# > - | 0 0 0 0
# > 1 1 | 0 0 0 1
# > 0 2 | 0 1 0 0
# > 0 0 | 1 2 0 0
board = [0]*3
on = [False,False]
CHECKPOINT_FIELDS = "winner stage pending board on".split()
def play(m):
    for i,x in enumerate(m):
        if x:
            on[i] = x == 1
    board[2] = int(all(on))
    if sum(on) == 1:
        board[on.index(True)] += 1
    if 2 in board[:2] or stage==59:
        return best(board[:2])


# @tailwind|Tailwind|2|live|2|Thrust with 1, brake with 2. Coast otherwise. Cross six units without stopping.|A,B,Speed A,Speed B
# > - | 0 0 0 1 1
# > 1 1 | 0 2 2 2 2
# > 0 2 | 0 4 3 2 1
# > 0 0 | 1 6 4 2 1
board = [0,0,1,1]
def play(m):
    for i,v in enumerate(m):
        board[i+2] = max(0,min(3,board[i+2]+(0,1,-1)[v]))
        board[i] += board[i+2]
    if max(board[:2])>=6 or 0 in board[2:]:
        return best([board[i] if board[i+2] else -1 for i in range(2)])


# @dash|Dash|2|live|2|Dash three units with 1. Dash needs two seconds to recharge. Walk one with 2. Race to seven.|A,B,Cooldown A,Cooldown B
# > - | 0 0 0 0 0
# > 1 2 | 0 3 1 2 0
# > 1 1 | 0 3 4 1 2
# > 2 2 | 0 4 5 0 1
# > 1 0 | 1 7 5 2 0
board = [0]*4
def play(m):
    for i,x in enumerate(m):
        dash = x==1 and not board[i+2]
        board[i] += 3*dash+(x==2)
        board[i+2] = 2 if dash else max(0,board[i+2]-1)
    if max(board[:2])>=7 or stage==29:
        return best(board[:2])


# @storm|Storm|2|live|2|Move left with 1 or right with 2. Stay near cell 4 as the storm contracts. Outside costs one heart.|A,B,Radius,HP A,HP B
# > - | 0 1 7 4 2 2
# > 2 2 | 0 2 8 3 2 1
# > 0 0 | 1 2 8 2 2 0
board = [1,7,4,2,2]
def play(m):
    board[2] -= 1
    for i,x in enumerate(m):
        board[i] = max(0,min(8,board[i]+(0,-1,1)[x]))
        board[i+3] -= abs(board[i]-4)>board[2]
    if min(board[3:])==0 or not board[2]:
        return best(board[3:])


# @lanes|Lanes|2|live|3|Switch lanes to avoid a rolling obstacle. The blocked lane advances cyclically. Survive ten seconds.|A,B,Hazard
# > - | 0 1 3 1
# > 2 3 | 0 2 3 2
# > 0 1 | 2 2 1 3
board = [1,3,1]
def play(m):
    board[:2] = [m[i] or board[i] for i in range(2)]
    safe = [x!=board[2] for x in board[:2]]
    board[2] = 1+board[2]%3
    if not all(safe) or stage==9:
        return best(safe)


# @hot-trail|Hot Trail|2|live|2|Move left with 1 or right with 2 on a loop of eight cells. Earlier positions burn. Avoid collisions.|A,B,Burn mask
# > - | 0 0 5 0
# > 2 1 | 0 1 4 33
# > 2 2 | 1 2 5 51
board = [0,5,0]
def play(m):
    for i in range(2):
        board[2] |= 1<<board[i]
        board[i] = (board[i]+(0,-1,1)[m[i]])%8
    alive = [not (board[2] & (1<<x)) for x in board[:2]]
    if board[0] == board[1]:
        return 255
    if not all(alive):
        return best(alive)


# @gravity-well|Gravity Well|2|live|2|Jump with 1 or drop with 2. Falling costs one height per second. Get closest to height 4 on second three.|A,B,Seconds
# > - | 0 2 2 3
# > 1 2 | 0 4 1 2
# > 0 1 | 0 3 3 1
# > 0 1 | 2 2 5 0
board = [2,2,3]
def play(m):
    board[2] -= 1
    for i,x in enumerate(m):
        board[i] = max(0,board[i]-1+3*(x==1))
    if not board[2]:
        return best([-abs(x-4) for x in board[:2]])


# @oxygen|Oxygen|2|live|2|Dive with 1 or surface with 2. Diving earns pearls and consumes air even without commands. Surface before air runs out. Four seconds.|Air A,Air B,Pearls A,Pearls B
# > - | 0 3 3 0 0
# > 1 1 | 0 2 2 1 1
# > 2 0 | 0 3 1 1 2
# > 0 0 | 1 3 0 1 3
board = [3,3,0,0]
under = [False]*2
CHECKPOINT_FIELDS = "winner stage pending board under".split()
def play(m):
    for i,x in enumerate(m):
        if x:
            under[i] = x == 1
        board[i] = board[i]-1 if under[i] else 3
        board[i+2] += under[i]
    if not min(board[:2]) or stage == 3:
        return best([board[i+2] if board[i] else -1 for i in range(2)])
