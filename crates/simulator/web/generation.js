/* Configuration generation tracking for the console.
 *
 * Every write carries `If-Match: "<boot_id>:<model_version>"` (D89) and the
 * server rejects a stale value with `409 model_version_conflict`. The console
 * refreshes the tracked value from any response that carries an etag, and it
 * refreshes on every `config_*` / `driver_*` runtime event — so a response that
 * was issued *before* a write can land *after* it and move the tracked
 * generation backwards. The operator's next save then 409s with an etag they
 * never wrote with.
 *
 * The fix is ordering, not arithmetic. Each request takes a sequence number when
 * it goes out; the response that established the generation we hold remembers
 * *its* number, and a response issued earlier may not replace that generation.
 *
 * Deliberately **not** a monotonic version check: `model_version` can go
 * backwards within one boot, because a candidate that fails to apply is rolled
 * back to the previous model (`apply_model` restores `old_model`). A newer
 * response reporting a lower version is telling the truth and must still apply;
 * an older response may not overwrite anything. Same reasoning across a process
 * restart, where `boot_id` changes and every in-flight pre-restart response is
 * simply older than the request that observed the new boot.
 */

export const READ = 'read';
export const WRITE = 'write';

/// Split `<boot_id>:<model_version>` into the pair the server compares against.
export function parseEtag(etag) {
  if (typeof etag !== 'string' || !etag) return null;
  // `<boot_id>:<model_version>` with both segments non-empty: `boot_id` comes
  // from `fresh_boot_id()` and the version is a `u64`, so anything else is a
  // malformed etag rather than a real generation.
  const match = /^([^:]+):(\d+)$/.exec(etag);
  if (!match) return null;
  const bootId = match[1];
  const model = Number(match[2]);
  return { bootId, model };
}

/// The generation a response asserts. Responses that carry no etag (the values
/// stream, `/api/v1/model`, `/api/v1/features`) assert nothing about generations
/// and must not be able to move one.
export function parseGeneration(payload) {
  if (!payload || typeof payload !== 'object') return null;
  if (typeof payload.etag !== 'string' || !payload.etag) return null;
  const parsed = parseEtag(payload.etag);
  if (!parsed) return null;
  return { etag: payload.etag, bootId: parsed.bootId, modelVersion: parsed.model };
}

export function createGeneration() {
  let issued = 0;
  // *Issue* sequence of the request whose response established the generation we
  // hold. `null` until the first authoritative answer arrives.
  let holder = null;
  // *Issue* sequence at the moment the server last spoke authoritatively (a
  // mutation ack, or the live generation on a 409). Anything issued at or before
  // this point predates a change the server has already committed, so none of it
  // may overwrite the generation we hold — even if its response arrives after
  // the authoritative one.
  let confirmed = 0;
  let writing = false;
  let queue = Promise.resolve();
  const current = { etag: null, bootId: null, modelVersion: null };

  function adopt(generation) {
    const changed = generation.etag !== current.etag
      || generation.modelVersion !== current.modelVersion
      || generation.bootId !== current.bootId;
    current.etag = generation.etag;
    current.bootId = generation.bootId;
    current.modelVersion = generation.modelVersion;
    return changed;
  }

  function outcome(changed, rejected) {
    return {
      changed,
      rejected,
      etag: current.etag,
      bootId: current.bootId,
      modelVersion: current.modelVersion,
    };
  }

  return {
    snapshot() {
      return { ...current };
    },

    // Take a token before the request goes out; its sequence is what orders the
    // response against the generation we hold.
    begin(kind = READ) {
      issued += 1;
      return { seq: issued, kind };
    },

    apply(token, payload) {
      const generation = parseGeneration(payload);
      if (!generation) return outcome(false, false);
      if (token.kind === WRITE) {
        // A mutation ack — or the `current_etag` of the 409 it turned into — is
        // the server's own statement about the change this client just made.
        // Nothing already landed can be more authoritative than it.
        confirmed = token.seq;
        holder = token.seq;
        return outcome(adopt(generation), false);
      }
      const predatesConfirmation = token.seq <= confirmed;
      const older = holder !== null && token.seq < holder;
      if ((predatesConfirmation || older) && generation.etag !== current.etag) {
        return outcome(false, true);
      }
      // Only ever forward: two responses can agree on the generation while being
      // issued far apart, and letting the later-arriving *earlier* one re-record
      // `holder` would hand a genuinely stale response a free pass afterwards.
      holder = holder === null ? token.seq : Math.max(holder, token.seq);
      return outcome(adopt(generation), false);
    },

    // A 409 carries the live server generation and invalidates everything still
    // in flight, because all of it predates the change we just learned about.
    adoptServer(payload) {
      const generation = parseGeneration(payload);
      if (!generation) return outcome(false, false);
      confirmed = issued;
      holder = issued;
      return outcome(adopt(generation), false);
    },

    // True while this tab holds a write that has not been acknowledged. Used to
    // keep an event-driven refresh from interleaving with the operator's save.
    isWriting() {
      return writing;
    },

    // Writes are serialized on one chain, so a second save cannot go out with an
    // etag the first one is about to invalidate. A rejected write is handed to
    // its caller but must not wedge the chain behind it.
    runWrite(task) {
      const run = queue.then(async () => {
        writing = true;
        try {
          return await task();
        } finally {
          writing = false;
        }
      });
      queue = run.then(() => {}, () => {});
      return run;
    },
  };
}
