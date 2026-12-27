# SPDX-License-Identifier: MIT-0
# Each marked block is a standalone rule module embedded by robio init.

# @forge|Forge|2|turn|3|Mine with 1, smelt two ore with 2, forge one ingot into a crown with 3. First crown wins.|Ore A,Bars A,Ore B,Bars B
# > - | 0 2 0 0 0
# ? 3 | 0 2 0 0 0
# > 2 | 0 0 1 0 0
# > 1 | 0 0 1 1 0
# > 3 | 1 0 0 1 0
board = [2,0,0,0]
def play(m):
    j = stage%2*2
    if max(m) == 1 and board[j]<10:
        board[j] += 1
    elif max(m) == 2 and board[j]>=2 and board[j+1]<5:
        board[j] -= 2
        board[j+1] += 1
    elif max(m) == 3 and board[j+1]:
        board[j+1] -= 1
        return stage%2+1
    else:
        return -1


# @barter|Barter|2|sealed|3|A offers gems and B offers grain. Each needs two units. Invalid trades leave both wallets intact.|Gems A,Grain A,Gems B,Grain B
# > - | 0 2 0 0 3
# ? 3 1 | 0 2 0 0 3
# > 2 2 | 254 0 2 2 1
board = [2,0,0,3]
def play(m):
    a,b = m
    if a > board[0] or b > board[3]:
        return -1
    board[:] = [board[0]-a,board[1]+b,board[2]+a,board[3]-b]
    if min(board[1:3]) >= 2:
        return 254
    if not min(board[0],board[3]):
        return 255


# @market|Market|2|sealed|2|Buy with 1 or sell with 2. Each excess buy lifts the next price. After two rounds the richest portfolio wins.|Price,Cash A,Cash B,Stock A,Stock B
# > - | 0 2 6 6 1 1
# > 1 1 | 0 4 4 4 2 2
# > 2 1 | 255 4 8 0 1 3
board = [2,6,6,1,1]
def play(m):
    delta = [3-2*x for x in m]
    for i,d in enumerate(delta):
        if board[1+i] < d*board[0] or board[3+i]+d < 0:
            return -1
    for i,d in enumerate(delta):
        board[1+i] -= d*board[0]
        board[3+i] += d
    board[0] = max(1,board[0]+sum(delta))
    if stage:
        return best([board[1+i]+board[0]*board[3+i] for i in range(2)])


# @claim|Claim|3|open|3|Grab an available relic. Lowest seat wins simultaneous disputes. Two relics win.|Ruby,Opal,Jet
# > - | 0 0 0 0
# > 3 3 1 | 0 3 0 1
# ? 0 1 0 | 0 3 0 1
# > 0 0 2 | 3 3 3 1
board = [0]*3
def play(m):
    old = board[:]
    for i,n in enumerate(m):
        if n and not board[n-1]:
            board[n-1] = i+1
    if old == board:
        return -1
    if all(board):
        return best([board.count(p) for p in (1,2,3)])
    for p in (1,2,3):
        if board.count(p) >= 2:
            return p


# @caravan|Caravan|2|turn|3|Carry wool with 1 or lead with 2. Weight limit 3. Sell with 3. First to six coins wins.|Load A,Value A,Load B,Value B
# > - | 0 0 0 0 0
# > 2 | 0 2 4 0 0
# > 1 | 0 2 4 1 2
# ? 2 | 0 2 4 1 2
# > 1 | 0 3 6 1 2
# > 2 | 0 3 6 3 6
# > 3 | 1 0 6 3 6
board = [0]*4
def play(m):
    k = stage%2*2
    n = max(m)
    if n == 3 and board[k] == 3:
        board[k] = 0
        return stage%2+1
    if n == 3 or n+board[k] > 3:
        return -1
    board[k] += n
    board[k+1] += 2*n


# @escrow|Escrow|2|open|2|Each deposits with 1. Withdraw with 2 before settlement. Both deposits unlock the chest.|A,B,Chest
# > - | 0 3 3 0
# > 1 0 | 0 0 3 3
# > 2 0 | 0 3 3 0
# > 0 1 | 0 3 0 3
# > 1 0 | 254 0 0 6
board = [3,3,0]
def play(m):
    for i,v in enumerate(m):
        if v:
            board[i] = 3*(v-1)
    board[2] = 6-sum(board[:2])
    if board[2] == 6:
        return 254


# @rental|Rental|2|turn|2|Move one or two spaces. Buy free plots for two coins, pay one on enemy plots. Bankrupt the rival or lead after six moves.|P1,P2,A,B,Cash A,Cash B
# > - | 0 0 0 0 0 3 3
# > 1 | 0 1 0 1 0 1 3
# > 1 | 0 1 1 1 0 2 2
# > 1 | 2 2 1 1 1 0 2
board = [0,0,0,0,3,3]
def play(m):
    i = stage%2
    board[i] = (board[i]+m[i])%3
    if board[i]:
        slot = 1+board[i]
        if not board[slot] and board[4+i]>=2:
            board[slot] = i+1
            board[4+i] -= 2
        elif board[slot] == 2-i:
            board[4+i] -= 1
            board[5-i] += 1
    if stage == 5 or not all(board[4:]):
        return best(board[4:])


# @factory|Factory|2|sealed|2|Build a machine with 1 or ship with 2. Machines produce once per round before shipping. Ship three units.|Lines A,Lines B,Crates A,Crates B,Sales A,Sales B
# > - | 0 1 1 0 0 0 0
# > 1 2 | 0 2 1 1 0 0 1
# > 2 2 | 1 2 1 0 0 3 2
board = [1,1,0,0,0,0]
def play(m):
    for i,x in enumerate(m):
        board[2+i] += board[i]
        if x == 1:
            board[i] += 1
        else:
            board[4+i] += board[2+i]
            board[2+i] = 0
    if max(board[4:]) >= 3 or stage == 9:
        return best(board[4:])


# @quarry|Quarry|3|sealed|3|Order stone. When stock runs out, rotate priority one seat per round. Collect the most.|Stock,A,B,C
# > - | 0 7 0 0 0
# > 1 1 2 | 0 3 1 1 2
# > 3 3 3 | 2 0 1 4 2
board = [7,0,0,0]
def play(m):
    for j in range(3):
        i = (j+stage)%3
        n = min(m[i],board[0])
        board[i+1] += n
        board[0] -= n
    if not board[0]:
        return best(board[1:])


# @granary|Granary|2|turn|2|Plant with 1 to triple your grain or harvest with 2. Lose one grain to spoilage each turn. Bank five to win.|Grain A,Grain B,Bank A,Bank B
# > - | 0 2 2 0 0
# > 1 | 0 5 2 0 0
# > 2 | 0 5 1 0 2
# > 2 | 1 1 1 5 2
board = [2,2,0,0]
def play(m):
    i = stage%2
    if m[i] == 1:
        board[i] = min(20,3*board[i])-1
    else:
        board[i+2] += board[i]
        board[i] = 1
    if board[i+2] >= 5:
        return i+1
