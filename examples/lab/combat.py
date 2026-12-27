# SPDX-License-Identifier: MIT-0
# Each marked block is a standalone rule module embedded by robio init.

# @shield|Shield|2|sealed|2|Strike for three with 1. Charge a shield with 2 to block the next two damage. Both strikes resolve together.|HP A,HP B,Guard A,Guard B
# > - | 0 4 4 0 0
# > 1 2 | 0 4 3 0 0
# > 1 1 | 1 1 0 0 0
board = [4,4,0,0]
def play(m):
    for i,x in enumerate(m):
        if x == 2:
            board[2+i] = 2
        if m[1-i] == 1:
            board[i] = max(0,board[i]-3+board[2+i])
            board[2+i] = 0
    if not min(board[:2]):
        return best(board[:2])


# @pressure|Pressure|2|sealed|2|Attack with 1 or apply two rounds of poison with 2. Poison ticks before direct damage.|HP A,HP B,Poison A,Poison B
# > - | 0 3 3 0 0
# > 2 1 | 0 2 2 0 1
# > 1 1 | 1 1 0 0 0
board = [3,3,0,0]
def play(m):
    for i in range(2):
        if m[1-i] == 2:
            board[i+2] = 2
        board[i] = max(0,board[i]-(board[i+2]>0)-(m[1-i]==1))
        board[i+2] = max(0,board[i+2]-1)
    if 0 in board[:2]:
        return best(board[:2])


# @stance|Stance|2|sealed|3|Strike with 1, parry a strike with 2 or break a parry with 3. Strikes beat breaks. Two consecutive wins finish a combo.|Streak A,Streak B
# > - | 0 0 0
# > 2 1 | 0 1 0
# > 3 2 | 1 2 0
board = [0,0]
def play(m):
    for i in range(2):
        board[i] = board[i]+1 if (m[i]-m[1-i])%3 == 1 else 0
    if max(board) == 2:
        return best(board)


# @magazine|Magazine|2|sealed|3|Fire with 1, reload with 2, dodge with 3. Dodge fails twice in a row. One hit wins.|Ammo A,Ammo B,Dodge A,Dodge B
# > - | 0 1 1 0 0
# > 1 3 | 0 0 1 0 1
# > 1 1 | 2 0 0 0 0
board = [1,1,0,0]
def play(m):
    fires = [m[i]==1 and board[i] for i in range(2)]
    for i,x in enumerate(m):
        board[i] = int(x == 2 or (board[i] and not fires[i]))
        board[2+i] = int(x == 3 and not board[2+i])
    hits = [fires[i] and not board[3-i] for i in range(2)]
    if any(hits):
        return best(hits)


# @resonance|Resonance|3|open|3|Coordinate against a boss. Build charge with 1, strike with 2, mend with 3. Each batch triggers one counterattack.|Boss,Party,Charge
# > - | 0 6 3 0
# > 1 0 0 | 0 6 2 1
# > 0 1 0 | 0 6 1 2
# > 0 0 2 | 254 0 1 0
board = [6,3,0]
def play(m):
    board[2] = min(4,board[2]+m.count(1))
    board[1] = min(3,board[1]+m.count(3))
    if 2 in m:
        board[0] = max(0,board[0]-m.count(2)*2*(board[2]+1))
        board[2] = 0
    if not board[0]:
        return 254
    board[1] -= 1
    if not board[1]:
        return 255


# @aggro|Aggro|2|sealed|2|Taunt with 1 for three threat or hit with 2 for two damage and one threat. The boss targets the highest threat. Both must survive.|Boss,HP A,HP B,Threat A,Threat B
# > - | 0 6 2 2 0 0
# > 1 2 | 0 4 1 2 3 1
# > 2 2 | 254 0 1 2 4 2
board = [6,2,2,0,0]
def play(m):
    for i,x in enumerate(m):
        board[i+3] += 3 if x == 1 else 1
        board[0] = max(0,board[0]-2*(x==2))
    if not board[0]:
        return 254
    board[1+int(board[4]>board[3])] -= 1
    if 0 in board[1:3]:
        return 255


# @healer|Healer|4|sealed|2|Two squads. Odd seats fire for two with 1 or guard with 2. Even seats heal one with 1 or boost damage with 2. Healing caps at three before damage. Surviving captain wins.|Squad A,Squad B
# > - | 0 3 3
# > 1 2 1 1 | 1 1 0
board = [3,3]
def play(m):
    for i in range(2):
        enemy = 2-2*i
        damage = (m[enemy]==1)*(2+(m[enemy+1]==2))
        board[i] = max(0,min(3,board[i]+(m[2*i+1]==1))-max(0,damage-(m[2*i]==2)))
    if 0 in board:
        return 255 if not any(board) else 1 if board[0] else 3


# @silence|Silence|2|sealed|3|Cast with 1, interrupt casts with 2 or jab with 3. A successful interrupt also stuns next round.|HP A,HP B,Stun A,Stun B
# > - | 0 2 2 0 0
# > 1 2 | 0 2 2 1 0
# > 2 1 | 2 0 2 0 0
board = [2,2,0,0]
def play(m):
    action = [x if not board[i+2] else 0 for i,x in enumerate(m)]
    for i,x in enumerate(action):
        other = action[1-i]
        board[2+i] = int(x == 1 and other == 2)
        board[i] = max(0,board[i]-(other==3)-2*(other==1 and x!=2))
    if 0 in board[:2]:
        return best(board[:2])


# @charge|Charge|2|sealed|2|Store energy with 1 up to three. Release it with 2. The stronger beam wins when combined power reaches three.|A,B,Beam A,Beam B
# > - | 0 0 0 0 0
# > 1 1 | 0 1 1 0 0
# > 1 2 | 0 2 0 0 1
# > 1 1 | 0 3 1 0 0
# > 2 2 | 1 0 0 3 1
board = [0]*4
def play(m):
    for i,x in enumerate(m):
        board[i+2] = board[i] if x==2 else 0
        board[i] = 0 if x==2 else min(3,board[i]+1)
    if sum(board[2:]) >= 3:
        return best(board[2:])


# @siege|Siege|2|turn|2|Attacker breaches with 1 or builds a ram with 2. Defender repairs with 1 or dismantles the ram with 2. Hold for three attacks.|Wall,Ram
# > - | 0 3 0
# > 2 | 0 3 1
# > 1 | 0 3 1
# > 1 | 1 0 1
board = [3,0]
def play(m):
    if m[0] == 1:
        board[0] = max(0,board[0]-1-2*board[1])
    elif m[0] == 2:
        board[1] = 1
    elif m[1] == 1:
        board[0] = min(3,board[0]+1)
    else:
        board[1] = 0
    if not board[0]:
        return 1
    if stage == 4:
        return 2
