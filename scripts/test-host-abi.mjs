#!/usr/bin/env node
/**
 * Regression tests for the beta.123 ABI fix (Gamma_Instance).
 * Run: node scripts/test-host-abi.mjs  (Node >= 22.18: imports the .ts util
 * directly via type stripping; no build step, no test runner in this repo.)
 *
 * Covers:
 *  1. pickPreferredAbi / filterHostAbis unit cases.
 *  2. The user's exact installed-image list (API 34 google_apis_playstore,
 *     x86_64 + arm64-v8a, alphabetical order): the pre-fix default was
 *     arm64-v8a, the post-fix default must be x86_64.
 */
import assert from 'node:assert/strict';
import { filterHostAbis, hostCompatibleAbis, pickPreferredAbi } from '../src/utils/hostAbi.ts';

let n = 0;
const check = (name, fn) => { fn(); n++; console.log(`ok ${n} - ${name}`); };

// ── unit cases ──
check('x86_64 host prefers x86_64 over arm64-v8a', () => {
  assert.equal(pickPreferredAbi(['arm64-v8a', 'x86_64'], 'x86_64'), 'x86_64');
  assert.deepEqual(hostCompatibleAbis('x86_64'), ['x86_64', 'x86']);
  assert.deepEqual(filterHostAbis(['arm64-v8a', 'x86_64'], 'x86_64'), ['x86_64']);
});
check('x86_64 host keeps x86 when it is the only runnable ABI', () => {
  assert.equal(pickPreferredAbi(['arm64-v8a', 'x86'], 'x86_64'), 'x86');
});
check('aarch64 host prefers arm64-v8a', () => {
  assert.equal(pickPreferredAbi(['x86_64', 'arm64-v8a'], 'aarch64'), 'arm64-v8a');
  assert.deepEqual(filterHostAbis(['x86_64', 'arm64-v8a'], 'aarch64'), ['arm64-v8a']);
});
check('unknown host arch imposes no preference', () => {
  assert.equal(pickPreferredAbi(['arm64-v8a', 'x86_64'], 'riscv64'), 'x86_64');
  assert.deepEqual(filterHostAbis(['arm64-v8a', 'x86_64'], ''), ['arm64-v8a', 'x86_64']);
});
check('filter falls back to the full list when nothing is host-runnable', () => {
  assert.deepEqual(filterHostAbis(['arm64-v8a'], 'x86_64'), ['arm64-v8a']);
});
check('empty list stays empty', () => {
  assert.equal(pickPreferredAbi([], 'x86_64'), '');
});

// ── user simulation: Gamma_Instance, API 34, google_apis_playstore ──
// Images as the backend lists them (directory scan order: alphabetical,
// so arm64-v8a comes first) on the user's E:\sdk.
const userImages = [
  { api_level: 34, abi: 'arm64-v8a', tag: 'google_apis_playstore' },
  { api_level: 34, abi: 'x86_64', tag: 'google_apis_playstore' },
];
const matching = userImages.filter((img) => img.api_level === 34);

// Pre-fix handleApiChange: setAbi(matching[0].abi)
check("pre-fix default for the user's image list was arm64-v8a", () => {
  assert.equal(matching[0].abi, 'arm64-v8a');
});

// Post-fix handleApiChange: pickPreferredAbi over the matching ABIs.
check("post-fix default for the user's image list is x86_64", () => {
  const abiList = [...new Set(matching.map((img) => img.abi))];
  assert.equal(pickPreferredAbi(abiList, 'x86_64'), 'x86_64');
  assert.deepEqual(filterHostAbis(abiList, 'x86_64'), ['x86_64']);
});

console.log(`\n${n} host-ABI tests passed`);
