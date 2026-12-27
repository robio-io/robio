# SPDX-License-Identifier: MIT-0
# Each marked block is a standalone rule module embedded by robio init.

# @penalty|Penalty|2|sealed|3|Alternate kicks for two turns. Match the striker's lane to save. Most goals wins.|A,B
# > - | 0 0 0
# > 3 1 | 0 1 0
# > 2 2 | 1 1 0
board = [0,0]
def play(m):
    board[stage] = int(m[0]!=m[1])
    if stage:
        return best(board)


# @rally|Rally|2|turn|3|Hit left, middle or right. A jump of two lanes misses. Survive eight hits to draw.|Lane,Hits
# > - | 0 2 0
# > 1 | 0 1 1
# > 3 | 1 1 1
board = [2,0]
def play(m):
    if abs(max(m)-board[0]) > 1:
        return 2-stage%2
    board[:] = [max(m),stage+1]
    if stage == 7:
        return 255


# @slipstream|Slipstream|3|sealed|3|Pick speed. Anyone one space behind the leader gets a boost of two. First past five wins.|A,B,C
# > - | 0 0 0 0
# > 3 2 1 | 0 3 2 1
# > 2 3 3 | 2 5 7 4
board = [0]*3
def play(m):
    lead = max(board)
    board[:] = [x+v+2*(x==lead-1) for x,v in zip(board,m)]
    if max(board)>5:
        return best(board)


# @pit-stop|Pit Stop|2|sealed|3|Cruise with 1, boost with 2 or refuel with 3. Boost uses two fuel and stalls on empty. Finish at five.|A,B,Fuel A,Fuel B
# > - | 0 0 0 2 2
# > 2 1 | 0 3 1 0 2
# > 2 2 | 0 3 4 0 0
# > 1 1 | 2 4 5 0 0
board = [0,0,2,2]
def play(m):
    for i,n in enumerate(m):
        if n == 3:
            board[2+i] = 2
        elif n == 1:
            board[i] += 1
        elif board[2+i]:
            board[2+i] -= 2
            board[i] += 3
    if max(board[:2])>=5:
        return best(board[:2])


# @curl|Curl|2|turn|6|Slide a stone. Landing on another stone displaces it by one. Closest to four wins.|Stone A,Stone B
# > - | 0 0 0
# > 4 | 0 4 0
# > 4 | 2 5 4
board = [0,0]
def play(m):
    board[stage] = max(m)
    if stage:
        board[0] += board[0] == board[1]
        return best([-abs(4-x) for x in board])


# @tug|Tug|2|sealed|3|Pull at strength 1 to 3. Can't repeat last strength. Pull the rope to 0 or 6.|Rope,Last A,Last B
# > - | 0 3 0 0
# > 3 1 | 0 5 3 1
# ? 3 2 | 0 5 3 1
# > 1 3 | 0 3 1 3
# > 2 1 | 0 4 2 1
# > 3 2 | 0 5 3 2
# > 2 1 | 1 6 2 1
board = [3,0,0]
def play(m):
    if any(a==b for a,b in zip(m,board[1:])):
        return -1
    board[:] = [min(6,max(0,board[0]+m[0]-m[1]))]+m
    if board[0] in (0,6):
        return 1 if board[0] else 2


# @vault-run|Vault Run|2|sealed|2|Run with 1 or jump with 2. Hurdles at steps 2 and 4. Jumping on flat ground costs one point. Four steps.|A,B,Next
# > - | 0 0 0 1
# > 1 2 | 0 1 0 2
# > 2 1 | 0 2 0 3
# > 1 1 | 0 3 1 4
# > 2 2 | 1 4 2 0
board = [0,0,1]
def play(m):
    for i,x in enumerate(m):
        board[i] += x == 1+stage%2
    board[2] = (stage+2)%5
    if stage==3:
        return best(board[:2])


# @darts|Darts|2|turn|6|Subtract a throw from 10. Finish exactly on an even throw. Busts pass the turn.|A,B
# > - | 0 10 10
# > 6 | 0 4 10
# > 5 | 0 4 5
# > 5 | 0 4 5
# > 5 | 0 4 5
# > 4 | 1 0 5
board = [10,10]
def play(m):
    i = stage%2
    left = board[i]-m[i]
    if left>1:
        board[i] = left
    if left==0 and not m[i]%2:
        board[i] = 0
        return i+1


# @photo-finish|Photo Finish|2|sealed|5|Race to ten. If both finish at once, compare exact fractions of the last step.|A,B
# > - | 0 0 0
# > 5 4 | 0 5 4
# > 4 4 | 0 9 8
# > 3 5 | 1 12 13
board = [0,0]
def play(m):
    a,b = board
    board[:] = [a+m[0],b+m[1]]
    if max(board)>=10:
        return best([-(10-a)*m[1],-(10-b)*m[0]])


# @serve|Serve|2|sealed|3|Server scores on a mismatch. Matching steals serve. First to two wins.|Server,A,B
# > - | 0 1 0 0
# > 1 1 | 0 2 0 0
# > 1 2 | 0 2 0 1
# > 3 1 | 2 2 0 2
board = [1,0,0]
def play(m):
    if m[0]==m[1]:
        board[0] = 3-board[0]
    else:
        board[board[0]] += 1
        if board[board[0]] == 2:
            return board[0]
