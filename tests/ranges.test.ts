import assert from "node:assert/strict";
import test from "node:test";
import { closeTime, windowStart } from "../shared/ranges.ts";

const day = (t: number) => new Date(t).toISOString().slice(0, 10);

test("windowStart counts calendar months back, YTD from January 1st", () => {
  const now = Date.UTC(2026, 9, 16, 12);
  assert.equal(day(windowStart("1m", now)), "2026-09-16");
  assert.equal(day(windowStart("1y", now)), "2025-10-16");
  assert.equal(day(windowStart("5y", now)), "2021-10-16");
  assert.equal(day(windowStart("ytd", now)), "2026-01-01");
});

test("windowStart clamps to the month's last day instead of overflowing", () => {
  assert.equal(day(windowStart("1m", Date.UTC(2026, 2, 31, 12))), "2026-02-28");
  assert.equal(day(windowStart("1y", Date.UTC(2024, 1, 29, 12))), "2023-02-28");
});

test("closeTime puts a daily close at the end of its day and a weekly one on Friday", () => {
  assert.equal(closeTime("2026-10-15", "daily"), Date.UTC(2026, 9, 16));
  assert.equal(closeTime("2026-10-12", "weekly"), Date.UTC(2026, 9, 17));
  assert.equal(closeTime("2026-10-15T13:30:00.000Z", "hourly"), Date.UTC(2026, 9, 15, 13, 30));
});
