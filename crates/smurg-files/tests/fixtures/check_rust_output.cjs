// Checks that the JavaScript libraries accept what the Rust engine sends. From the repository root:
//
//   SMURG_FILES_EXPORT=/tmp/x.json cargo test -p smurg-files --test docs export_for_javascript_check
//   source scripts/env.sh && node crates/smurg-files/tests/fixtures/check_rust_output.cjs /tmp/x.json
//
// It applies the open state, a sync step 2 reply (through y-protocols' readSyncMessage) and the update
// the engine sent after merging a file change on disk, and compares the texts.
'use strict'
const fs = require('fs')
const path = require('path')
const root = path.resolve(__dirname, '../../../..')
const pnpm = (p) => path.join(root, 'node_modules/.pnpm', p)
const proto = pnpm('y-protocols@1.0.7_yjs@13.6.33/node_modules')
const Y = require(path.join(proto, 'yjs'))
const sync = require(path.join(proto, 'y-protocols/dist/sync.cjs'))
const encoding = require(pnpm('lib0@0.2.118/node_modules/lib0/dist/encoding.cjs'))
const decoding = require(pnpm('lib0@0.2.118/node_modules/lib0/dist/decoding.cjs'))

const v = JSON.parse(fs.readFileSync(process.argv[2], 'utf8'))
const bytes = (h) => Uint8Array.from(Buffer.from(h, 'hex'))
const fail = (m) => { console.error('FAIL: ' + m); process.exit(1) }

// 1. open: a fresh Y.Doc applies the whole state.
const a = new Y.Doc()
Y.applyUpdate(a, bytes(v.state))
const before = a.getText('content').toString()
if (before !== 'héllo\r\nwörld 😀') fail('open state text: ' + JSON.stringify(before))

// 2. sync step 2 through y-protocols' own reader.
const b = new Y.Doc()
const enc = encoding.createEncoder()
const type = sync.readSyncMessage(decoding.createDecoder(bytes(v.step2)), enc, b, 'server')
if (type !== sync.messageYjsSyncStep2) fail('message type ' + type)
if (b.getText('content').toString() !== before) fail('step 2 text')

// 3. the disk merge update.
Y.applyUpdate(a, bytes(v.disk_update))
if (a.getText('content').toString() !== v.text_after) fail('after merge: ' + JSON.stringify(a.getText('content').toString()))
console.log('ok: yjs accepts the open state, the step 2 reply and the disk merge update')
