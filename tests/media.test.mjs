import assert from "node:assert/strict";
import test from "node:test";
import { windowListeners } from "../src/windowListeners.ts";
import { detectPlatformLabel, formatDuration, historyUrlKey, parseWebUrl, schedulePreview } from "../src/media.ts";

test("history keys ignore cosmetic variants while preserving media identity", () => {
  const key = raw => historyUrlKey(new URL(raw));
  for (const [host, tracker] of [["youtube.com", "si"], ["instagram.com", "igshid"], ["x.com", "fbclid"]]) {
    const expected = key(`https://${host}/watch?a=1&v=abc`);
    for (const prefix of ["", "www."]) {
      for (const suffix of ["", "/"]) {
        const variant = `https://${prefix}${host.toUpperCase()}.:443/watch${suffix}?v=abc&${tracker}=1&utm_source=x&a=1#player`;
        assert.equal(key(variant), expected);
        assert.equal(key(key(variant)), expected);
      }
    }
    for (const distinct of ["watch?a=1&v=def", "other?a=1&v=abc", "watch?a=1&a=2&v=abc"]) {
      assert.notEqual(key(`https://${host}/${distinct}`), expected);
    }
  }
  for (const route of ["#/", "#!/"]) {
    assert.notEqual(key("https://media.example/" + route + "a"), key("https://media.example/" + route + "b"));
  }
  assert.notEqual(key("https://example.org/?si=1"), key("https://example.org/?si=2"));
});

test("URL hints respect scheme and exact host boundaries", () => {
  for (const input of ["ftp://youtube.com", "file:///x.com", "", "//instagram.com"]) {
    assert.equal(parseWebUrl(input), null);
  }
  for (const [domain, label] of [["youtube.com", "YouTube"], ["x.com", "X (Twitter)"], ["instagram.com", "Instagram"]]) {
    for (const host of [domain, "M." + domain.toUpperCase() + "."]) {
      assert.equal(detectPlatformLabel(parseWebUrl("  HTTPS://" + host + "/ ")), label);
    }
    for (const host of ["evil-" + domain, domain + ".example", "not" + domain]) {
      assert.equal(detectPlatformLabel(parseWebUrl("http://" + host)), "Genel");
    }
  }
});

test("duration formatting carries seconds and minutes at exact boundaries", () => {
  for (const [s, text] of [[0, "00:00"], [59, "00:59"], [60, "01:00"], [3599, "59:59"], [3600, "01:00:00"], [36001, "10:00:01"]]) {
    assert.equal(formatDuration(s), text);
  }
});

test("unmount removes each listener exactly once, including late registrations", async () => {
  for (const closeBeforeReady of [false, true]) {
    const ready = Promise.withResolvers();
    let dispatch;
    let stopped = 0;
    const received = [];
    const listeners = windowListeners((_event, callback) => {
      dispatch = callback;
      return ready.promise;
    });
    const registered = listeners.register("download-progress", value => received.push(value));
    dispatch({ payload: "running" });
    if (closeBeforeReady) listeners.close();
    ready.resolve(() => { stopped++; });
    await registered;
    listeners.close();
    dispatch({ payload: "stale" });
    listeners.close();
    assert.equal(stopped, 1);
    assert.deepEqual(received, ["running"]);
  }
});

test("preview debounce, stale responses, rejection and cleanup use a virtual clock", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const shown = [];
  const calls = [];
  const start = name => {
    const request = Promise.withResolvers();
    const stop = schedulePreview(() => { calls.push(name); return request.promise; }, value => shown.push(value));
    return { ...request, stop };
  };
  const cancelled = start("unmounted");
  t.mock.timers.tick(499);
  cancelled.stop();
  const old = start("old");
  t.mock.timers.tick(500);
  old.stop();
  const current = start("current");
  t.mock.timers.tick(500);
  current.resolve("current");
  await Promise.resolve();
  old.resolve("late");
  await Promise.resolve();
  const failed = start("failed");
  t.mock.timers.tick(500);
  failed.reject(new Error("fixture"));
  await Promise.resolve();
  assert.deepEqual(calls, ["old", "current", "failed"]);
  assert.deepEqual(shown, ["current"]);
});
