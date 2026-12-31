"""Independent checks of the exact subset written by mapac-enc.

This is a test oracle for local outputs. Derive packet bytes and timing from
the file rather than accepting the encoder's counters as ground truth.
"""
import hashlib
import mmap
import struct

from corpus import check, digest, tag


def word(data, at, n=4):
    check(0 <= at <= len(data) - n, "truncated field")
    return int.from_bytes(data[at:at+n], 'big')


def caf(data, rate, channels):
    check(data[:8] == b'caff\0\1\0\0', "CAF header")
    index = {}
    off = 8
    while off < len(data):
        key, n = data[off:off+4], word(data, off+4, 8)
        off += 12
        check(key not in index and n <= len(data)-off, "CAF chunk")
        index[key] = off, off+n
        off += n
    check(set(index) == {b'desc', b'chan', b'kuki', b'data', b'pakt'}, "CAF chunks")

    def body(key):
        start, end = index[key]
        return data[start:end]

    check(body(b'desc') == struct.pack('>d4s5I', rate, b'apac', 0, 0, 1024, channels, 0),
          "CAF description")
    check(body(b'chan') == struct.pack('>3I', tag(channels), 0, 0), "CAF speaker mapping")
    start, end = index[b'data']
    check(word(data, start) == 0, "CAF edits")
    table = body(b'pakt')
    check(len(table) >= 24, "CAF packet header")
    count, valid, pre, post = struct.unpack_from('>2Q2I', table)
    sizes = []
    n = 0
    for v in table[24:]:
        n = n * 128 + (v & 127)
        check(n <= 16 << 20, "CAF packet size")
        if v < 128:
            sizes.append(n)
            n = 0
    check(len(sizes) == count and table[-1] < 128, "CAF packet sizes")
    return body(b'kuki'), sizes, (start+4, end), (valid, pre, post), None


def boxes(data, start, end):
    found = {}
    while start < end:
        n, key = word(data, start), data[start+4:start+8]
        header = 8
        if n == 1:
            n, header = word(data, start+8, 8), 16
        check(header <= n <= end-start and key not in found, "BMFF box")
        found[key] = start+header, start+n
        start += n
    return found


def table(payload, columns):
    check(word(payload, 0) == 0, "sample table version or flags")
    check(len(payload) == 8+word(payload, 4)*struct.calcsize(columns), "sample table size")
    return list(struct.iter_unpack(columns, payload[8:]))


def mp4(data, rate):
    root = boxes(data, 0, len(data))
    check(b'moov' in root and b'mdat' in root and b'moof' not in root, "MP4 top level")

    def body(index, key):
        start, end = index[key]
        return data[start:end]

    check(body(root, b'ftyp') == b'mp42\0\0\0\0mp42isom', "incompatible file type")
    moov = boxes(data, *root[b'moov'])
    trak = boxes(data, *moov[b'trak'])
    mdia = boxes(data, *trak[b'mdia'])
    check(body(mdia, b'hdlr')[8:12] == b'soun', "sound handler")
    edits = boxes(data, *trak[b'edts'])
    edit = body(edits, b'elst')
    v = edit[0]
    check(v in (0, 1) and word(edit, 4) == 1 and word(edit, len(edit)-4) == 65536, "edit")
    width = 4+4*v
    valid, pre = word(edit, 8, width), word(edit, 8+width, width)
    for index, key in [(moov, b'mvhd'), (trak, b'tkhd'), (mdia, b'mdhd')]:
        value = body(index, key)
        check(value[0] == v, "unexpected time version")
        if key != b'tkhd':
            check(word(value, 12+8*v) == rate, "MP4 sample timebase")
        ticks = word(value, (20 if key == b'tkhd' else 16)+8*v, width)
        if key == b'mdhd':
            media = ticks
        else:
            check(ticks == valid, "inconsistent edit duration")
    minf = boxes(data, *mdia[b'minf'])
    stbl = boxes(data, *minf[b'stbl'])
    stsd = body(stbl, b'stsd')
    check(word(stsd, 4) == 1 and word(stsd, 8)+8 == len(stsd) and stsd[12:16] == b'apac',
          "MP4 sample description")
    check(stsd[16:44] == struct.pack('>7I', 0, 1, 0, 0, 0x20010, 0, rate << 16),
          "APAC sample entry")
    cookie = stsd[44:]
    stsz = body(stbl, b'stsz')
    count = word(stsz, 8)
    check(word(stsz, 4) == 0 and len(stsz) == 12+count*4, "variable sample size table")
    sizes = [s for s, in struct.iter_unpack('>I', stsz[12:])]
    check(table(body(stbl, b'stts'), '>II') == [(count, 1024)] and media == count*1024,
          "MP4 packet timeline")
    wide = b'co64' in stbl
    chunks = table(body(stbl, b'co64' if wide else b'stco'), '>Q' if wide else '>I')
    runs = table(body(stbl, b'stsc'), '>III')
    check(runs and runs[0][0] == 1 and runs[-1][0] <= len(chunks), "MP4 chunk coverage")
    start, end = root[b'mdat']
    offset, i, row = start, 0, 0
    for k, (chunk,) in enumerate(chunks, 1):
        if row+1 < len(runs) and k == runs[row+1][0]:
            row += 1
        _, length, desc = runs[row]
        check(chunk == offset and desc == 1 and 0 < length <= count-i, "chunk assignment")
        offset += sum(sizes[i:i+length])
        i += length
    check(i == count and offset == end and row+1 == len(runs), "chunk mapping")
    sync = [index-1 for index, in table(body(stbl, b'stss'), '>I')]
    check(body(stbl, b'sgpd') == b'\1\0\0\0prol\0\0\0\2\0\0\0\1\0\1', "roll description")
    grouping = body(stbl, b'sbgp')
    check(grouping[:8] == b'\0\0\0\0prol', "preroll group type")
    groups = table(grouping[:4]+grouping[8:], '>II')
    free, i = [], 0
    for length, dependency in groups:
        check(length and length <= count-i and dependency in (0, 1), "dependency span")
        if dependency == 0:
            free.extend(range(i, i+length))
        i += length
    check(i == count and free == sync, "dependency and sync samples disagree")
    return cookie, sizes, (start, end), (valid, pre, media-valid-pre), sync


def inspect(path, rate, channels, frames, preroll):
    with path.open('rb') as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        if path.suffix.lower() == '.caf':
            result = caf(data, rate, channels)
        else:
            result = mp4(data, rate)
        cookie, sizes, (offset, end), (valid, pre, post), sync = result
        check(cookie[4:8] == b'dapa' and word(cookie, 0) == len(cookie), "invalid dapa")
        check(valid == frames and pre == 1024 and 0 <= post < 1024 and
              valid + pre + post == len(sizes)*1024, "incorrect priming, length or remainder")
        sequence = hashlib.sha256()
        previous = b''
        last = skipped = embedded = oversized = 0
        points = []
        for i, size in enumerate(sizes):
            check(0 < size <= min(16 << 20, end-offset), "invalid packet range")
            packet = data[offset:offset+size]
            sequence.update(struct.pack('>I', size))
            sequence.update(packet)
            offset += size
            due = preroll and i-last >= 75
            refresh = packet[0] >> 6 == 2
            check(refresh or packet[0] >> 6 == 1, "unsupported outer frame type")
            if refresh:
                check(due and len(previous) <= 2048*channels and size <= 4096*channels,
                      "early or oversized refresh")
            elif due and len(previous) <= 2048*channels:
                # Replacing the 2-bit type-1 prefix with a byte-aligned
                # prefix may save one byte, depending on core padding.
                check(len(previous)+size+3 > 4096*channels, "unnecessary refresh delay")
                oversized += 1
            if refresh:
                check(word(packet, 0, 3) == 0x880000+8*len(previous) and
                      packet[3:3+len(previous)] == previous, "bad preroll copy")
                last = i
                points.append(i)
                embedded += len(previous)
            elif due:
                skipped += 1
            previous = packet
        check(offset == end, "unreferenced audio data")
        check(sync is None or sync == [0]+points, "sync samples do not match actual bitstream")
        intervals = [b-a for a, b in zip([0]+points, points)]
        return dict(cookie_sha256=digest(cookie), packets_sha256=sequence.hexdigest(),
                    packets=len(sizes), payload_bytes=sum(sizes), max_packet_bytes=max(sizes),
                    valid_frames=frames, priming_frames=pre, remainder_frames=post,
                    refreshes=len(points), oversized_outer=oversized, embedded_bytes=embedded, skipped_packets=skipped,
                    first_packet=points[0] if points else None, last_packet=last or None,
                    min_interval=min(intervals, default=None), max_interval=max(intervals, default=None),
                    last_interval=intervals[-1] if intervals else None,
                    delayed_refreshes=sum(gap > 75 for gap in intervals),
                    pending=preroll and len(sizes)-1-last >= 75)
