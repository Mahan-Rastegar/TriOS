<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# The 9P subset

`lib/ninep` implements the whole 9P2000 message set. Integers are little-endian. A message is
`size[4] type[1] tag[2] body`; `size` counts every byte including itself. A string is `len[2]` then that many bytes
of UTF-8 with no terminator. A qid is 13 bytes: `type[1] version[4] path[8]`. `NOTAG` is `0xFFFF` and `NOFID` is
`0xFFFFFFFF`. A walk has at most 16 names (`MAXWELEM`). `iounit` is at most `msize - 24` (`IOHDRSZ`).

| T message | no. | body | R message | no. | body |
|---|---|---|---|---|---|
| Tversion | 100 | msize[4] version[s] | Rversion | 101 | msize[4] version[s] |
| Tauth | 102 | afid[4] uname[s] aname[s] | Rauth | 103 | aqid[13] |
| Tattach | 104 | fid[4] afid[4] uname[s] aname[s] | Rattach | 105 | qid[13] |
| (none) | 106 | | Rerror | 107 | ename[s] |
| Tflush | 108 | oldtag[2] | Rflush | 109 | |
| Twalk | 110 | fid[4] newfid[4] nwname[2] wname[s]... | Rwalk | 111 | nwqid[2] qid[13]... |
| Topen | 112 | fid[4] mode[1] | Ropen | 113 | qid[13] iounit[4] |
| Tcreate | 114 | fid[4] name[s] perm[4] mode[1] | Rcreate | 115 | qid[13] iounit[4] |
| Tread | 116 | fid[4] offset[8] count[4] | Rread | 117 | count[4] data[count] |
| Twrite | 118 | fid[4] offset[8] count[4] data[count] | Rwrite | 119 | count[4] |
| Tclunk | 120 | fid[4] | Rclunk | 121 | |
| Tremove | 122 | fid[4] | Rremove | 123 | |
| Tstat | 124 | fid[4] | Rstat | 125 | n[2] stat[n] |
| Twstat | 126 | fid[4] n[2] stat[n] | Rwstat | 127 | |

The stat structure is `size[2] type[2] dev[4] qid[13] mode[4] atime[4] mtime[4] length[8] name[s] uid[s] gid[s] muid[s]`,
where `size` counts the bytes after itself, and the `n` in Rstat and Twstat is `size + 2`.

## Decoding rules in `lib/ninep`

* The buffer must hold exactly one message: `size` equal to the buffer length, otherwise an error. `frame_len` reads
  a stream prefix so a caller can split messages.
* Every length is checked against the remaining bytes before it is used; nothing panics on any input (a test feeds
  random bytes and every truncation of valid messages).
* Strings must be valid UTF-8. Types 106 (Terror) and unknown types are errors.
* A walk with more than 16 names, a count that does not match the data, and trailing bytes are errors.
* Encoding fails with `TooLong` if the output buffer is too small, and never writes past it.
