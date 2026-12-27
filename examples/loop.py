# Robio live. One private, full-duplex socket, inherited as descriptor 0.
import socket
import struct

def checkpoint(header_tick, reader, channel):
    # Reserved seat count zero. These messages never travel to a player.
    import json
    from collections import deque
    op = reader.read(1)
    if op == b"S":
        values = [sorted(v) if isinstance(v, set) else list(v) if isinstance(v, deque) else v
                  for v in (globals()[k] for k in CHECKPOINT_FIELDS)]
        data = json.dumps([header_tick, values], separators=(",", ":"), allow_nan=False).encode()
        if not 0 < len(data) <= 1048576:
            raise ValueError("oversized game checkpoint")
        channel.sendall(struct.pack("<I", len(data)) + data)
    elif op == b"L":
        size, = struct.unpack("<I", reader.read(4))
        if not 0 < size <= 1048576:
            raise ValueError("invalid checkpoint size")
        saved_tick, values = json.loads(reader.read(size))
        if saved_tick != header_tick or len(values) != len(CHECKPOINT_FIELDS):
            raise ValueError("incompatible game checkpoint")
        for k, value in zip(CHECKPOINT_FIELDS, values):
            current = globals()[k]
            if isinstance(current, deque):
                value = deque(value, maxlen=current.maxlen)
            elif isinstance(current, set):
                value = set(value)
            globals()[k] = value
        channel.sendall(b"R")
    else:
        raise ValueError("unknown game checkpoint operation")


capacity = globals().get("SEATS", 2)
timed = globals().get("PROTOCOL", 1) == 2
with socket.socket(fileno=0) as channel:
    reader = channel.makefile("rb")
    while header := reader.read(5):
        tick, seats = struct.unpack("<IB", header)
        if not seats and globals().get("CHECKPOINT_FIELDS"):
            checkpoint(tick, reader, channel)
            continue
        assert seats == capacity
        if globals().get("PRESENCE", False):
            ONLINE_MASK = int.from_bytes(reader.read((seats+7)//8), "little")
        commands, timing = [], []
        for _ in range(seats):
            size, = struct.unpack("<H", reader.read(2))
            if timed:
                timing.append(struct.unpack("<BBB", reader.read(3)))
            commands.append(reader.read(size))
        views = step(tick, commands, timing) if timed else step(tick, commands)
        assert len(views) == seats
        channel.sendall(b"".join(struct.pack("<H", len(v)) + v for v in views))
