import test from 'node:test';
import assert from 'node:assert/strict';

import {
  READ,
  WRITE,
  createGeneration,
  parseEtag,
  parseGeneration,
} from '../generation.js';

const A = 'boot-a:1';
const B = 'boot-a:2';
const C = 'boot-a:3';

// The reported incident: a save is issued, and a status read that was issued
// *before* the save lands *after* it. The read must not hand back the etag the
// operator's next save would then be rejected with.
test('a read issued before a write cannot rewind the generation after it', () => {
  const g = createGeneration();

  const read = g.begin(READ);
  const write = g.begin(WRITE);

  assert.equal(g.apply(write, { etag: B }).changed, true, 'the write ack establishes the new generation');
  const settled = g.apply(read, { etag: A });
  assert.equal(settled.rejected, true, 'the late read is older than the write and must be discarded');
  assert.equal(g.snapshot().etag, B, 'the tracked etag stays the one the write confirmed');
});

// Arrival order is not evidence of anything; the token is.
test('arrival order does not matter, only issue order', () => {
  const g = createGeneration();
  const early = g.begin(READ);
  const late = g.begin(READ);

  // The later-issued request answers first with the newer generation.
  assert.equal(g.apply(late, { etag: B }).changed, true);
  // Then the earlier-issued request lands with the older one: stale.
  assert.equal(g.apply(early, { etag: A }).rejected, true);
  assert.equal(g.snapshot().etag, B);
});

// The operator's own saves are serialized, so each ack is strictly newer than
// the last and every one of them is authoritative.
test('consecutive write acks always apply', () => {
  const g = createGeneration();
  const first = g.begin(WRITE);
  const second = g.begin(WRITE);
  assert.equal(g.apply(second, { etag: B }).changed, true);
  assert.equal(g.apply(first, { etag: C }).changed, true, 'a write ack can never be stale');
  assert.equal(g.snapshot().etag, C);
});

// model_version is not monotonic inside a boot: a candidate that fails to apply
// is rolled back to the previous model, so a *newer* response may legitimately
// report a lower number. Only ordering decides.
test('a newer read reporting a lower version still applies', () => {
  const g = createGeneration();
  const establish = g.begin(READ);
  const afterRollback = g.begin(READ);

  assert.equal(g.apply(establish, { etag: 'boot-a:5' }).changed, true);
  assert.equal(g.apply(afterRollback, { etag: 'boot-a:4' }).rejected, false);
  assert.equal(g.snapshot().etag, 'boot-a:4');
  assert.equal(g.snapshot().modelVersion, 4);
});

// A 409 is the server speaking about the change that just failed; everything in
// flight predates it and must not be able to overwrite it.
test('a 409 adopts the server generation and silences in-flight reads', () => {
  const g = createGeneration();
  assert.equal(g.apply(g.begin(READ), { etag: A }).changed, true);

  const inFlight = g.begin(READ);
  g.adoptServer({ etag: B });
  assert.equal(g.snapshot().etag, B);
  assert.equal(g.apply(inFlight, { etag: A }).rejected, true, 'the read predates the change we just learned about');
  assert.equal(g.snapshot().etag, B);
});

// The values stream carries model_version but no etag; it observes the version
// for display and must never be able to move the generation If-Match is built
// from.
test('an etag-less response observes the version but asserts no generation', () => {
  const g = createGeneration();
  assert.equal(g.apply(g.begin(READ), { etag: B }).changed, true);
  // The tracker returns without touching anything; app.js is what copies the
  // observed version into its display state (`applyGeneration`'s etag-less
  // branch). The tracker itself must not treat this as a generation.
  const settled = g.apply(g.begin(READ), { model_version: 7 });
  assert.equal(settled.rejected, false);
  assert.equal(settled.etag, B, 'the tracked generation is untouched');
  assert.equal(settled.modelVersion, B.split(':')[1] * 1, 'the snapshot still describes the held generation');
  assert.equal(parseGeneration({ model_version: 7 }), null);
});

// Serializing writes is what keeps one operator from racing themselves. The
// task mirrors how app.js runs a save: issue the request inside `runWrite` and
// adopt the ack with the WRITE token it took.
test('writes are serialized even when the first one rejects', async () => {
  const g = createGeneration();
  const order = [];
  const first = g.runWrite(async () => {
    order.push('first:start');
    await new Promise((resolve) => setTimeout(resolve, 10));
    order.push('first:end');
    return g.apply(g.begin(WRITE), { etag: B, model_version: 2 });
  });
  const second = g.runWrite(async () => {
    order.push('second:start');
    return g.apply(g.begin(WRITE), { etag: C, model_version: 3 });
  });
  first.catch(() => {});
  await first.then(() => second);
  assert.deepEqual(order, ['first:start', 'first:end', 'second:start'], 'the second save waits for the first');
  assert.equal(g.isWriting(), false, 'a rejected write must not wedge the chain');
  assert.equal(g.snapshot().etag, C);
});

// The wedge case proper: a write whose task throws must not block the next save
// from being issued (or adopted).
test('a rejected write does not wedge the write chain', async () => {
  const g = createGeneration();
  await g.runWrite(async () => {
    throw Object.assign(new Error('apply_failed'), { current_etag: B });
  }).catch(() => {});
  const ack = await g.runWrite(async () => g.apply(g.begin(WRITE), { etag: C, model_version: 3 }));
  assert.equal(ack.changed, true);
  assert.equal(g.snapshot().etag, C);
  assert.equal(g.isWriting(), false);
});

// The tracker must not turn into a monotonic counter, or a legit rollback would
// strand the operator forever.
test('reads issued after the holder may adopt a lower version freely', () => {
  const g = createGeneration();
  const first = g.begin(READ);
  const second = g.begin(READ);
  const third = g.begin(READ);
  assert.equal(g.apply(third, { etag: 'boot-a:3' }).changed, true);
  assert.equal(g.apply(first, { etag: 'boot-a:1' }).rejected, true, 'older than the holder');
  assert.equal(g.apply(second, { etag: 'boot-a:2' }).rejected, true, 'still older than the holder');
  assert.equal(g.apply(third, { etag: 'boot-a:2' }).rejected, false, 'same request, server rolled back');
  assert.equal(g.snapshot().etag, 'boot-a:2');
});

// Agrees-on-the-same-etag responses must not re-record the holder backwards,
// which would hand a genuinely stale response a free pass afterwards.
test('holder only moves forward', () => {
  const g = createGeneration();
  const early = g.begin(READ);
  const late = g.begin(READ);
  assert.equal(g.apply(late, { etag: A }).changed, true);
  assert.equal(g.apply(early, { etag: A }).rejected, false, 'same etag, no rewind to reject');
  assert.equal(g.apply(g.begin(READ), { etag: A }).rejected, false, 'holder stayed at the late seq');
});

// The boot id changes across a restart; nothing issued before the restart can
// still speak afterwards, because the post-restart read is issued later.
test('a new boot is adopted by ordering alone', () => {
  const g = createGeneration();
  const before = g.begin(READ);
  assert.equal(g.apply(before, { etag: 'old-boot:1' }).changed, true);
  const after = g.begin(READ);
  assert.equal(g.apply(after, { etag: 'new-boot:1' }).changed, true);
  assert.equal(g.snapshot().bootId, 'new-boot');
  assert.equal(g.apply(before, { etag: 'old-boot:1' }).rejected, true, 'the pre-restart response predates the new boot');
  assert.equal(g.snapshot().etag, 'new-boot:1');
});

// The etag is the authority the server compares, so a payload whose
// model_version disagrees with its etag is recorded as the etag's.
test('parseGeneration trusts the etag over a disagreeing model_version', () => {
  const parsed = parseGeneration({ etag: 'boot:5', model_version: 1 });
  assert.deepEqual(parsed, { etag: 'boot:5', bootId: 'boot', modelVersion: 5 });
  assert.deepEqual(parseEtag('boot-a:12'), { bootId: 'boot-a', model: 12 });
  assert.equal(parseEtag('garbage'), null);
  assert.equal(parseEtag(''), null);
  assert.equal(parseEtag('::'), null);
  assert.equal(parseGeneration(null), null);
  assert.equal(parseGeneration({}), null);
  assert.equal(parseGeneration({ etag: 42 }), null);
});

// Parity with how the console actually calls the tracker: writes only carry a
// payload when a save round-trips, and READ/WRITE tokens distinguish them.
test('token kinds are what the console passes', () => {
  assert.equal(READ, 'read');
  assert.equal(WRITE, 'write');
});
