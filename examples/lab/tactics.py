# SPDX-License-Identifier: MIT-0
# Each marked block is a standalone rule module embedded by robio init.

# @heaps|Heaps|2|turn|6|Take 1 to 3 tokens from A or use 4 to 6 to take 1 to 3 from B. Last token wins.|A,B
# > - | 0 2 3
# ? 3 | 0 2 3
# > 6 | 0 2 0
# > 2 | 2 0 0
board = [2,3]
def play(m):
    pile,n = divmod(max(m)-1,3)
    if board[pile] <= n:
        return -1
    board[pile] -= n+1
    if not any(board):
        return stage%2+1


# @last-light|Last Light|3|turn|3|Extinguish 1 to 3 lights. The player just before whoever takes the last one wins.|Lights
# > - | 0 6
# > 3 | 0 3
# > 2 | 0 1
# > 1 | 2 0
board = [6]
def play(m):
    if max(m) > board[0]:
        return -1
    board[0] -= max(m)
    if not board[0]:
        return (stage-1)%3+1


# @euclid|Euclid|2|turn|6|Subtract a multiple of the smaller number from the larger. Reach zero exactly.|Low,High
# > - | 0 4 10
# ? 3 | 0 4 10
# > 2 | 0 2 4
# > 2 | 2 0 2
board = [4,10]
def play(m):
    a,b = board
    if max(m)*a > b:
        return -1
    board[:] = sorted((a,b-max(m)*a))
    if not board[0]:
        return stage%2+1


# @double-take|Double Take|2|turn|8|Take at most twice what the last player took. Empty the jar to win.|Jar,Limit
# > - | 0 8 2
# > 2 | 0 6 4
# ? 5 | 0 6 4
# > 2 | 0 4 4
# > 4 | 1 0 0
board = [8,2]
def play(m):
    n = max(m)
    if n > board[1]:
        return -1
    board[0] -= n
    board[1] = min(board[0],2*n)
    if not board[0]:
        return stage%2+1


# @factors|Factors|2|turn|6|Take an unused number and give its remaining proper divisors to your rival. Most points wins.|Mask,P1,P2
# > - | 0 63 0 0
# > 6 | 0 24 6 6
# > 4 | 0 16 6 10
# > 5 | 1 0 11 10
board = [63,0,0]
def play(m):
    n = max(m)
    if not board[0] & (1<<(n-1)):
        return -1
    i = stage%2
    for x in range(1,n+1):
        bit = 1<<(x-1)
        if board[0]&bit and n%x == 0:
            board[1+(i if x==n else 1-i)] += x
            board[0] ^= bit
    if not board[0]:
        return best(board[1:])


# @prime-trap|Prime Trap|2|turn|4|Add 1 to 4. Landing on a prime loses. Reach 16 or more safely to win.|Total
# > - | 0 6
# > 3 | 0 9
# > 2 | 1 11
board = [6]
def play(m):
    board[0] += max(m)
    n = board[0]
    if all(n%d for d in range(2,n)):
        return 2-stage%2
    if n >= 16:
        return stage%2+1


# @cascade|Cascade|2|turn|3|Add a chip. A stack of three bursts to its right. Push a chip beyond stack 3.|Left,Middle,Right
# > - | 0 1 2 2
# > 1 | 0 2 2 2
# > 1 | 2 0 0 0
board = [1,2,2]
def play(m):
    for j in range(max(m)-1,3):
        board[j] = (board[j]+1)%3
        if board[j]:
            return
    return stage%2+1


# @cycle|Cycle|2|turn|3|Add 1 to 3 on a dial modulo 5. Avoid every previously visited number.|Dial,Seen mask
# > - | 0 0 1
# > 2 | 0 2 5
# > 3 | 1 0 5
board = [0,1]
def play(m):
    board[0] = (board[0]+max(m))%5
    flag = 1<<board[0]
    if board[1]&flag:
        return 2-stage%2
    board[1] |= flag


# @mirror|Mirror|2|turn|3|Append a digit. Complete a palindrome of length at least three in the last four digits.|A,B,C,D
# > - | 0 0 0 0 0
# > 3 | 0 0 0 0 3
# > 1 | 0 0 0 3 1
# > 3 | 1 0 3 1 3
board = [0]*4
def play(m):
    board[:] = board[1:]+[max(m)]
    if board[1] == board[3] or board == board[::-1]:
        return stage%2+1


# @cut-cake|Cut the Cake|2|turn|6|Player 1 splits seven slices into two piles. Player 2 selects pile 1 or 2. The larger share wins.|Left,Right,P1,P2
# > - | 0 0 0 0 0
# > 4 | 0 4 3 0 0
# ? 3 | 0 4 3 0 0
# > 2 | 1 4 3 4 3
board = [0]*4
def play(m):
    if not stage:
        board[:2] = [m[0],7-m[0]]
    elif m[1] > 2:
        return -1
    else:
        board[2:] = [board[2-m[1]],board[m[1]-1]]
        return best(board[2:])
