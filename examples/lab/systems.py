# SPDX-License-Identifier: MIT-0
# Each marked block is a standalone rule module embedded by robio init.

# @conveyor|Conveyor|2|turn|3|Enqueue cargo 1 or 2, or dispatch the oldest item with 3. Dispatch your own number twice to win.|Head,Tail,A,B
# > - | 0 0 0 0 0
# > 1 | 0 1 0 0 0
# > 2 | 0 1 2 0 0
# > 3 | 0 2 0 1 0
# > 3 | 0 0 0 1 1
# > 1 | 0 1 0 1 1
# > 2 | 0 1 2 1 1
# > 3 | 1 2 0 2 1
from collections import deque
queue = deque()
scores = [0,0]
CHECKPOINT_FIELDS = "winner stage pending queue scores".split()
def view(i):
    return list(queue)+[0]*(2-len(queue))+scores
def play(m):
    i = stage%2
    if m[i]==3 and queue:
        scores[i] += queue.popleft()==i+1
    elif m[i]!=3 and len(queue)<2:
        queue.append(m[i])
    else:
        return -1
    if scores[i]==2:
        return i+1


# @rewind|Rewind|2|turn|3|Add 1 or 2 to reach six. Use 3 once per player to undo the last addition.|Total,Undo A,Undo B
# > - | 0 0 1 1
# > 2 | 0 2 1 1
# > 3 | 0 0 1 0
# > 2 | 0 2 1 0
# ? 3 | 0 2 1 0
# > 2 | 0 4 1 0
# > 2 | 1 6 1 0
history = []
board = [0,1,1]
CHECKPOINT_FIELDS = "winner stage pending history board".split()
def play(m):
    i = stage%2
    if m[i] == 3:
        if not history or not board[1+i]:
            return -1
        board[1+i] = 0
        board[0] = history.pop()
    else:
        history.append(board[0])
        board[0] += m[i]
    if board[0]>=6:
        return i+1


# @keyring|Keyring|2|open|4|Collect keys 1 and 2. Use 3 to combine your team's keys into a master key. Use 4 to escape.|Keys A,Keys B,Master
# > - | 0 0 0 0
# > 1 0 | 0 1 0 0
# > 0 2 | 0 1 2 0
# > 3 0 | 0 0 0 1
# > 0 4 | 254 0 0 1
board = [0]*3
def play(m):
    for i,n in enumerate(m):
        if n in (1,2) and not board[2]:
            board[i] |= n
    if 3 in m and board[0]|board[1]==3:
        board[:] = [0,0,1]
    if 4 in m and board[2]:
        return 254


# @priority|Priority|3|sealed|3|Queue a spell with delay 1 to 3 and equal damage. Earlier spells resolve first against a boss with five HP. Seat order breaks ties. Last hit wins.|HP,First,Last
# > - | 0 5 0 0
# > 3 1 2 | 1 0 2 1
board = [5,0,0]
def play(m):
    order = sorted(range(3),key=m.__getitem__)
    board[1] = order[0]+1
    for i in order:
        board[2] = i+1
        board[0] = max(0,board[0]-m[i])
        if not board[0]:
            return i+1


# @pipeline|Pipeline|3|open|2|Player 1 creates a parcel. Player 2 seals it. Player 3 ships. Use 1 to work or 2 to discard your input. New items wait one step.|Raw,Sealed,Shipped
# > - | 0 0 0 0
# > 1 0 0 | 0 1 0 0
# > 0 1 0 | 0 0 1 0
# > 0 0 1 | 254 0 0 1
board = [0]*3
def play(m):
    for i in (2,1,0):
        if m[i] and (not i or board[i-1]):
            if m[i] == 1 and board[i]:
                continue
            if i:
                board[i-1] = 0
            if m[i]==1:
                board[i] = 1
    if board[2]:
        return 254


# @portal|Portal|2|turn|3|Move 1 to 3. Portal 2 leads to 4 then 5. Portals 3 and 6 form a loop and reject the move. Reach 7.|A,B
# > - | 0 0 0
# ? 3 | 0 0 0
# > 2 | 0 5 0
# > 1 | 0 5 1
# ? 1 | 0 5 1
# > 2 | 1 7 1
board = [0,0]
links = {2:4,4:5,3:6,6:3}
def play(m):
    i = stage%2
    x = board[i]+m[i]
    seen = set()
    while x in links:
        if x in seen:
            return -1
        seen.add(x)
        x = links[x]
    board[i] = x
    if x>=7:
        return i+1


# @blackout|Blackout|2|sealed|3|Choose a power node. Matching overloads that node. Different choices restore both. Restore the network together.|A,B,C
# > - | 0 0 0 0
# > 1 2 | 0 1 1 0
# > 1 1 | 0 0 1 0
# > 3 1 | 254 1 1 1
board = [0]*3
def play(m):
    for x in m:
        board[x-1] = int(m[0]!=m[1])
    if all(board):
        return 254


# @territory|Territory|2|turn|4|Paint one cell. Adjacent pairs count once each round. First to three points wins.|1,2,3,4,A,B
# > - | 0 0 0 0 0 0 0
# > 1 | 0 1 0 0 0 0 0
# > 4 | 0 1 0 0 2 0 0
# > 2 | 0 1 1 0 2 1 0
# > 3 | 0 1 1 2 2 2 1
# > 3 | 1 1 1 1 2 4 1
board = [0]*6
def play(m):
    p = stage%2+1
    if board[max(m)-1] == p:
        return -1
    board[max(m)-1] = p
    for a,b in zip(board[:3],board[1:4]):
        if a and a==b:
            board[3+a] += 1
    if max(board[4:])>=3:
        return best(board[4:])


# @mutiny|Mutiny|4|open|2|Each crew member can support the captain with 1 or join the mutiny with 2. Three votes end the game. Change sides until then.|My vote,Support,Mutiny
# > - | 0 0 0 0
# > 2 0 0 0 | 0 2 0 1 | 0 0 0 1 | 0 0 0 1 | 0 0 0 1
# > 0 2 0 0 | 0 2 0 2 | 0 2 0 2 | 0 0 0 2 | 0 0 0 2
# > 0 0 0 2 | 2 2 0 3 | 2 2 0 3 | 2 0 0 3 | 2 2 0 3
votes = [0]*4
CHECKPOINT_FIELDS = "winner stage pending votes".split()
def view(i):
    return [votes[i],votes.count(1),votes.count(2)]
def play(m):
    votes[:] = [new or old for old,new in zip(votes,m)]
    for side in (1,2):
        if votes.count(side)>=3:
            return side


# @match-point|Match Point|2|sealed|3|Choose a lane. Matching scores for A and differing scores for B. Win a set with two points. First to two sets wins.|A,B,Sets A,Sets B
# > - | 0 0 0 0 0
# > 1 2 | 0 0 1 0 0
# > 1 3 | 0 0 0 0 1
# > 2 2 | 0 1 0 0 1
# > 2 1 | 0 1 1 0 1
# > 2 3 | 2 0 0 0 2
board = [0]*4
def play(m):
    i = int(m[0]!=m[1])
    board[i] += 1
    if board[i]==2:
        board[:2] = [0,0]
        board[i+2] += 1
    if board[i+2]==2:
        return i+1
