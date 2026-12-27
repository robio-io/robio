# SPDX-License-Identifier: MIT-0
# Each marked block is a standalone rule module embedded by robio init.

# @three-lines|Three Lines|2|turn|9|Claim a free square. Make a row, column or diagonal of three.|1,2,3,4,5,6,7,8,9
# > - | 0 0 0 0 0 0 0 0 0 0
# > 1 | 0 1 0 0 0 0 0 0 0 0
# ? 1 | 0 1 0 0 0 0 0 0 0 0
# > 4 | 0 1 0 0 2 0 0 0 0 0
# > 2 | 0 1 1 0 2 0 0 0 0 0
# > 5 | 0 1 1 0 2 2 0 0 0 0
# > 3 | 1 1 1 1 2 2 0 0 0 0
board = [0]*9
lines = [(0,1,2),(3,4,5),(6,7,8),(0,3,6),(1,4,7),(2,5,8),(0,4,8),(2,4,6)]
def play(m):
    i = stage % 2
    n = m[i]-1
    if board[n]:
        return -1
    board[n] = i+1
    if any(board[a] == board[b] == board[c] == i+1 for a,b,c in lines):
        return i+1
    if all(board):
        return 255


# @gravity|Gravity|2|turn|3|Drop a stone down a column. Fill the bottom row with your stones to win.|Top 1,Top 2,Top 3,Base 1,Base 2,Base 3
# > - | 0 0 0 0 0 0 0
# > 1 | 0 0 0 0 1 0 0
# > 1 | 0 2 0 0 1 0 0
# ? 1 | 0 2 0 0 1 0 0
# > 2 | 0 2 0 0 1 1 0
# > 2 | 0 2 2 0 1 1 0
# > 3 | 1 2 2 0 1 1 1
board = [0]*6
def play(m):
    i = stage % 2
    x = m[i]-1
    if board[x]:
        return -1
    board[x if board[x+3] else x+3] = i+1
    if board[3:] == [i+1]*3:
        return i+1
    if all(board[3:]):
        return 255


# @bracket|Bracket|2|turn|6|Place on the strip to flip enemies between friendly stones. A player without legal moves loses.|1,2,3,4,5,6
# > - | 0 0 1 2 1 2 0
# ? 1 | 0 0 1 2 1 2 0
# > 6 | 0 0 1 2 1 1 1
# > 1 | 2 2 2 2 1 1 1
board = [0,1,2,1,2,0]
def flips(x, player):
    if board[x]:
        return []
    captured = []
    for d in (-1,1):
        run = []
        y = x+d
        while 0 <= y < 6 and board[y] == 3-player:
            run.append(y)
            y += d
        if 0 <= y < 6 and board[y] == player:
            captured.extend(run)
    return captured
def play(m):
    p = 1 + stage % 2
    x = m[p-1]-1
    run = flips(x,p)
    if not run:
        return -1
    for n in run+[x]:
        board[n] = p
    if not any(flips(y,3-p) for y in range(6)):
        return p


# @bridge|Bridge|2|turn|6|Player 1 connects left to right. Player 2 connects top to bottom on a 3 by 2 grid. Use shared edges.|1,2,3,4,5,6
# > - | 0 0 0 0 0 0 0
# > 1 | 0 1 0 0 0 0 0
# > 2 | 0 1 2 0 0 0 0
# > 3 | 0 1 2 1 0 0 0
# > 5 | 2 1 2 1 0 2 0
board = [0]*6
def play(m):
    i = stage % 2
    x = m[i]-1
    if board[x]:
        return -1
    board[x] = i+1
    edge, goal = (([0,3],[2,5]),([0,1,2],[3,4,5]))[i]
    todo, seen = edge, set()
    while todo:
        v = todo.pop()
        if v in seen or board[v] != i+1:
            continue
        if v in goal:
            return i+1
        seen.add(v)
        todo.extend(u for u in range(6) if abs(u%3-v%3)+abs(u//3-v//3) == 1)
    if all(board):
        return 255


# @forced-jump|Forced Jump|2|turn|7|Move your leading pawn forward 1 or capture by jumping 2. Captures are mandatory. Reach the opposite end or capture the last rival.|1,2,3,4,5,6,7
# > - | 0 1 0 0 2 0 0 0
# > 2 | 0 0 1 0 2 0 0 0
# > 3 | 0 0 1 2 0 0 0 0
# ? 3 | 0 0 1 2 0 0 0 0
# > 4 | 1 0 0 0 1 0 0 0
board = [1,0,0,2,0,0,0]
def play(m):
    i = stage % 2
    x = board.index(i+1)
    d = 1-2*i
    jump = board[x+d] != 0
    y = x+d*(1+jump)
    if not 0 <= y < 7 or y != m[i]-1:
        return -1
    board[x] = board[x+d] = 0
    board[y] = i+1
    if jump or y in (0,6):
        return i+1


# @switches|Switches|2|turn|4|Press a lamp to toggle it and its neighbors. Turn off the last lamp to win.|1,2,3,4
# > - | 0 1 0 0 1
# > 2 | 0 0 1 1 1
# > 3 | 2 0 0 0 0
board = [1,0,0,1]
def play(m):
    x = max(m)-1
    for y in range(max(0,x-1),min(4,x+2)):
        board[y] ^= 1
    if not any(board):
        return stage%2+1


# @enclosure|Enclosure|2|turn|4|Lay an unused fence. Whoever places the last of four edges claims the paddock.|N,E,S,W
# > - | 0 0 0 0 0
# > 3 | 0 0 0 1 0
# > 2 | 0 0 2 1 0
# > 1 | 0 1 2 1 0
# > 4 | 2 1 2 1 2
board = [0]*4
def play(m):
    x = max(m)-1
    if board[x]:
        return -1
    board[x] = stage%2+1
    if all(board):
        return board[x]


# @ring-sow|Ring Sow|2|turn|4|Pick a nonempty pit. Distribute its stones clockwise. Win when the last stone lands in a previously empty pit.|1,2,3,4
# > - | 0 2 1 1 1
# > 1 | 0 0 2 2 1
# > 3 | 2 1 2 0 2
board = [2,1,1,1]
def play(m):
    x = max(m)-1
    if not board[x]:
        return -1
    n, board[x] = board[x], 0
    for _ in range(n):
        x = (x+1)%4
        board[x] += 1
    if board[x] == 1:
        return stage%2+1


# @knight-path|Knight Path|2|turn|9|Jump the knight on a 3 by 3 board. No revisits. Trap the next player to win.|Position,Visited
# > - | 0 1 1
# ? 2 | 0 1 1
# > 6 | 0 6 2
# > 7 | 0 7 3
# > 2 | 0 2 4
# > 9 | 0 9 5
# > 4 | 0 4 6
# > 3 | 0 3 7
# > 8 | 1 8 8
board = [1,1]
seen = {0}
CHECKPOINT_FIELDS = "winner stage pending board seen".split()
def legal(v):
    x = board[0]-1
    return v not in seen and abs(v%3-x%3)*abs(v//3-x//3) == 2
def play(m):
    v = max(m)-1
    if not legal(v):
        return -1
    seen.add(v)
    board[:] = [v+1,len(seen)]
    if not any(map(legal,range(9))):
        return stage%2+1


# @tile-merge|Tile Merge|2|turn|2|Slide left or right. Equal adjacent tiles merge once per slide. Create an 8.|A,B,C,D
# > - | 0 2 2 2 2
# > 1 | 0 4 4 0 0
# > 2 | 2 0 0 0 8
board = [2]*4
def play(m):
    d = 3-2*max(m)
    row = [x for x in board[::d] if x]
    out = []
    while row:
        x = row.pop(0)
        if row and row[0] == x:
            x += row.pop(0)
        out.append(x)
    updated = (out + [0]*(4-len(out)))[::d]
    if updated == board:
        return -1
    board[:] = updated
    if 8 in board:
        return stage%2+1
