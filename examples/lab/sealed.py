# SPDX-License-Identifier: MIT-0
# Each marked block is a standalone rule module embedded by robio init.

# @triangle|Triangle|2|sealed|3|1 beats 3, 2 beats 1, 3 beats 2. First to two wins.|P1,P2,Last A,Last B
# > - | 0 0 0 0 0
# > 1 1 | 0 0 0 1 1
# > 1 3 | 0 1 0 1 3
# > 3 2 | 1 2 0 3 2
board = [0]*4
def play(m):
    a,b = m
    board[2:] = m
    if a != b:
        board[(a-b)%3-1] += 1
    if 2 in board[:2]:
        return best(board[:2])


# @blind-auction|Blind Auction|3|sealed|9|High bidder pays the second highest bid. Equal top bids cancel the sale.|Winner,Price
# > - | 0 0 0
# > 4 9 7 | 2 2 7
board = [0,0]
def play(m):
    p = best(m)
    if p != 255:
        board[:] = [p,sorted(m)[-2]]
    return p


# @minority|Minority|5|sealed|2|Pick a color. The first player in the minority gets the prize. Unanimity destroys it.|Red,Blue
# > - | 0 0 0
# > 1 1 2 1 2 | 3 3 2
board = [0,0]
def play(m):
    board[:] = [m.count(1),m.count(2)]
    return m.index(1+board.index(min(board)))+1 if all(board) else 255


# @unique-low|Unique Low|4|sealed|6|Lowest untied choice wins. Duplicate choices disappear.|Survivors,Lowest
# > - | 0 0 0
# > 1 4 1 3 | 4 2 3
board = [0,0]
def play(m):
    singles = [n for n in m if m.count(n) == 1]
    board[:] = [len(singles),min(singles,default=0)]
    return 1+m.index(board[1]) if singles else 255


# @parity|Parity|2|sealed|5|Show fingers. Player 1 wins even totals and player 2 wins odd.|Sum,Parity
# > - | 0 0 0
# > 2 5 | 2 7 1
board = [0,0]
def play(m):
    board[:] = [sum(m),sum(m)%2]
    return 1+board[1]


# @outguess|Outguess|2|sealed|9|Choose the closest number to two thirds of the mean. Ties split the pot.|Target x3,Error A x3,Error B x3
# > - | 0 0 0 0
# > 3 9 | 1 12 3 15
board = [0]*3
def play(m):
    board[:] = [sum(m)]+[abs(3*v-sum(m)) for v in m]
    return best([-v for v in board[1:]])


# @pledge|Pledge|3|sealed|5|Contribute to a shared goal of 9. If funded, the player with the most remaining coins wins.|Pot,Coins A,Coins B,Coins C
# > - | 0 0 5 5 5
# > 5 1 3 | 2 9 0 4 2
board = [0,5,5,5]
def play(m):
    board[:] = [sum(m)]+[5-n for n in m]
    return best(board[1:]) if sum(m) >= 9 else 255


# @split-armies|Split Armies|2|sealed|5|Send 1 to 5 soldiers north. The rest of six go south. North pays double.|North A,North B,South A,South B,Points A,Points B
# > - | 0 0 0 0 0 0 0
# > 2 4 | 2 2 4 4 2 1 2
board = [0]*6
def play(m):
    a,b = m
    board[:] = [a,b,6-a,6-b,2*(a>b)+(b>a),2*(b>a)+(a>b)]
    return best(board[4:])


# @trust|Trust|2|sealed|2|Cooperate with 1 or defect with 2. Two rounds. Mutual aid pays 3 each, lone defection pays 5, mutual defection pays 1.|P1,P2
# > - | 0 0 0
# > 1 1 | 0 3 3
# > 2 1 | 1 8 3
board = [0,0]
def play(m):
    for i in range(2):
        board[i] += ((3,0),(5,1))[m[i]-1][m[1-i]-1]
    if stage:
        return best(board)


# @runoff|Runoff|3|sealed|3|Vote for a player. A majority elects the captain. Split votes trigger a second election.|Votes 1,Votes 2,Votes 3
# > - | 0 0 0 0
# > 1 2 3 | 0 1 1 1
# > 2 2 1 | 2 1 2 0
board = [0]*3
def play(m):
    board[:] = [m.count(i+1) for i in range(3)]
    if max(board) >= 2 or stage:
        return best(board)
