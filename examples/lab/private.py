# SPDX-License-Identifier: MIT-0
# Each marked block is a standalone rule module embedded by robio init.

# @radar|Radar|2|turn|6|Ping a cell to sink the other ship. A miss shows only you the distance to target. 9 means unknown.|Your ship,Range
# > - | 0 2 9 | 0 5 9
# > 3 | 0 2 2 | 0 5 9
# > 2 | 2 2 2 | 2 5 0
ships = [2,5]
ranges = [9,9]
CHECKPOINT_FIELDS = "winner stage pending ships ranges".split()
def view(i):
    return [ships[i],ranges[i]]
def play(m):
    i = stage%2
    ranges[i] = abs(m[i]-ships[1-i])
    if not ranges[i]:
        return i+1


# @vault|Vault|2|turn|8|The keeper sets a secret code. The thief gets two guesses and receives private hints. 1 means higher and 2 lower. The keeper waits with 1.|Code,Hint
# > - | 0 0 0
# > 6 | 0 6 0 | 0 0 0
# > 4 | 0 6 0 | 0 0 1
# > 1 | 0 6 0 | 0 0 1
# > 6 | 2 6 0 | 2 6 0
board = [0,0]
def view(i):
    return [board[0] if not i or winner else 0,board[1] if i else 0]
def play(m):
    if not stage:
        board[0] = m[0]
    elif stage%2:
        if m[1] == board[0]:
            board[1] = 0
            return 2
        board[1] = 1 if m[1] < board[0] else 2
        if stage == 3:
            return 1
    elif m[0] != 1:
        return -1


# @trump|Trump|2|turn|6|Play your card. Suit 1 covers 1 to 3, suit 2 covers 4 to 6. Follow suit if possible. Otherwise suit 2 beats suit 1.|Hand A,Hand B,Lead,Reply
# > - | 0 2 6 0 0 | 0 3 4 0 0
# ? 3 | 0 2 6 0 0 | 0 3 4 0 0
# > 2 | 0 0 6 2 0 | 0 3 4 2 0
# ? 4 | 0 0 6 2 0 | 0 3 4 2 0
# > 3 | 2 0 6 2 3 | 2 0 4 2 3
hands = [[2,6],[3,4]]
board = [0,0]
CHECKPOINT_FIELDS = "winner stage pending hands board".split()
def view(i):
    return hands[i]+board
def play(m):
    i = stage
    v = m[i]
    if v not in hands[i]:
        return -1
    if i and (v>3) != (board[0]>3) and any((x>3)==(board[0]>3) for x in hands[i]):
        return -1
    hands[i][hands[i].index(v)] = 0
    board[i] = v
    if i:
        return best(board)


# @spyglass|Spyglass|3|turn|3|The scout inspects one player. Each other player names the spy. Both must identify the spy for the scout to win. Role 2 is spy.|Your role,Scan,Accusations
# > - | 0 1 0 0 | 0 2 0 0 | 0 1 0 0
# > 2 | 0 1 2 0 | 0 2 0 0 | 0 1 0 0
# > 1 | 0 1 2 1 | 0 2 0 1 | 0 1 0 1
# > 2 | 2 1 2 2 | 2 2 0 2 | 2 1 0 2
roles = [1,2,1]
votes = []
CHECKPOINT_FIELDS = "winner stage pending roles votes".split()
def view(i):
    return [roles[i],roles[votes[0]-1] if not i and votes else 0,max(0,len(votes)-1)]
def play(m):
    votes.append(max(m))
    if stage == 2:
        return 1 if votes[1:] == [2,2] else 2


# @draft|Draft|3|sealed|2|Take one of two cards and pass the other clockwise. Highest combined attack wins. Doubles add 5.|First,Second,Score
# > - | 0 1 5 0 | 0 2 4 0 | 0 3 6 0
# > 2 1 2 | 0 3 0 5 | 0 1 0 2 | 0 4 0 6
# > 1 1 1 | 3 0 0 8 | 3 0 0 3 | 3 0 0 10
hands = [[1,5],[2,4],[3,6]]
scores = [0]*3
CHECKPOINT_FIELDS = "winner stage pending hands scores".split()
def view(i):
    return hands[i]+[scores[i]]
def play(m):
    if stage and 2 in m:
        return -1
    left = []
    for i,x in enumerate(m):
        card = hands[i].pop(x-1)
        scores[i] += card+5*(scores[i]==card)
        left.append(hands[i][0])
    for i in range(3):
        hands[i] = [0 if stage else left[i-1],0]
    if stage:
        return best(scores)


# @shade|Shade|2|sealed|5|The runner chooses a location. The guard shines a light. A near miss reveals the runner for one round. Escape twice to win.|Position,Spotted,Distance
# > - | 0 0 0 0
# > 4 1 | 0 4 0 3 | 0 1 0 0
# > 2 3 | 1 2 2 1 | 1 3 2 0
board = [0,0]
def view(i):
    d = abs(board[0]-board[1])
    return [board[i],board[0] if d <= 1 else 0,d if not i else 0]
def play(m):
    board[:] = m
    if m[0] == m[1]:
        return 2
    if stage:
        return 1


# @pair-hunt|Pair Hunt|2|turn|4|Take turns revealing cards. Match the previous player's card to win. Your last peek stays private.|Your peek,Last slot
# > - | 0 0 0
# > 1 | 0 8 1 | 0 0 1
# ? 1 | 0 8 1 | 0 0 1
# > 3 | 2 8 3 | 2 8 3
deck = [8,3,8,3]
peeks = [0,0]
CHECKPOINT_FIELDS = "winner stage pending deck peeks last".split()
def view(i):
    return [peeks[i],last]
last = 0
def play(m):
    global last
    if last == max(m):
        return -1
    last = max(m)
    i = stage%2
    peeks[i] = deck[last-1]
    if peeks[0] == peeks[1]:
        return i+1


# @bluff|Bluff|2|turn|5|Player 1 claims a rank. Player 2 challenges with 1 or passes with 2. A challenge reveals whether the claim exceeds the card.|Your card,Claim,Revealed
# > - | 0 3 0 0 | 0 2 0 0
# > 5 | 0 3 5 0 | 0 2 5 0
# ? 3 | 0 3 5 0 | 0 2 5 0
# > 1 | 2 3 5 3 | 2 2 5 3
cards = [3,2]
board = [0,0]
CHECKPOINT_FIELDS = "winner stage pending cards board".split()
def view(i):
    return [cards[i]]+board
def play(m):
    if not stage:
        board[0] = m[0]
    elif m[1] == 1:
        board[1] = cards[0]
        return 1+int(board[0]>board[1])
    elif m[1] == 2:
        return 1
    else:
        return -1


# @escape-route|Escape Route|2|turn|5|Evader moves one space. Hunter guesses a cell. Even evader moves leave a public trail. Survive two guesses.|Your location,Trail
# > - | 0 3 0 | 0 1 0
# > 4 | 0 4 0 | 0 1 0
# > 3 | 0 4 0 | 0 3 0
# > 5 | 0 5 5 | 0 3 5
# > 4 | 1 5 5 | 1 4 5
loc = [3,1]
trail = 0
CHECKPOINT_FIELDS = "winner stage pending loc trail".split()
def view(i):
    return [loc[i],trail]
def play(m):
    global trail
    if not stage%2:
        if abs(m[0]-loc[0]) != 1:
            return -1
        loc[0] = m[0]
        if stage == 2:
            trail = loc[0]
    else:
        loc[1] = m[1]
        if loc[0] == loc[1]:
            return 2
        if stage == 3:
            return 1


# @minefield|Minefield|2|turn|5|Plant a hidden mine. Player 2 probes one cell, then the miner passes with 1. Cross in two safe probes or hit the mine.|Mine,Clue,Last probe
# > - | 0 0 0 0
# > 4 | 0 4 0 0 | 0 0 0 0
# > 3 | 0 4 0 3 | 0 0 1 3
# > 1 | 0 4 0 3 | 0 0 1 3
# > 4 | 1 4 0 4 | 1 4 0 4
board = [0,0]
def view(i):
    x,y = board
    return [x if not i or winner else 0,int(i and y and abs(y-x)==1),y]
def play(m):
    if stage == 0:
        board[0] = m[0]
    elif stage%2:
        if board[1] == m[1]:
            return -1
        board[1] = m[1]
        if board[0] == board[1]:
            return 1
        if stage == 3:
            return 2
    elif m[0] != 1:
        return -1
