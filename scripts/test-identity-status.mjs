#!/usr/bin/env node
/**
 * Regression test for the beta.123 device-identity fix.
 * Run: node scripts/test-identity-status.mjs
 *
 * Root cause: fork App.tsx passed a translated status string
 * ('运行中' / '已停止') to DeviceIdentityPanel, but the panel compares
 * against the English status ('running'), so both apply buttons were
 * permanently disabled. The fix passes the raw status through.
 *
 * This repo has no React test runner, so the test verifies the actual
 * wiring in source: the prop expression in App.tsx, the comparison in
 * DeviceIdentityPanel.tsx, and the resulting enabled/hint behaviour for
 * each device status. It fails if anyone re-introduces a translated
 * string into the device_status prop.
 */
import assert from 'node:assert/strict';
import fs from 'node:fs';

const app = fs.readFileSync(new URL('../src/App.tsx', import.meta.url), 'utf8');
const panel = fs.readFileSync(
  new URL('../src/components/DeviceIdentityPanel.tsx', import.meta.url), 'utf8');

let n = 0;
const check = (name, fn) => { fn(); n++; console.log(`ok ${n} - ${name}`); };

check('App.tsx passes the raw device status to DeviceIdentityPanel', () => {
  const m = app.match(/device_status=\{([^}]+)\}/);
  assert.ok(m, 'device_status prop not found in App.tsx');
  assert.equal(m[1].trim(), 'selectedDevice.status');
  assert.ok(!/运行中|已停止/.test(m[1]), 'prop must not translate the status');
});

check('DeviceIdentityPanel compares against English "running"', () => {
  assert.ok(panel.includes("device_status === 'running'"), 'isRunning comparison missing');
  assert.ok(panel.includes("device_status !== 'running'"), 'guard comparisons missing');
});

check('no other translated status string is fed into panel logic', () => {
  const logicLines = panel.split('\n').filter((l) => /===|!==/.test(l) && /运行中|已停止/.test(l));
  assert.deepEqual(logicLines, []);
});

// Simulate the panel's derivation for each status value.
const isRunning = (device_status) => device_status === 'running';
const applyDisabled = (device_status, loading) => !isRunning(device_status) || loading;
const hintShown = (device_status) => !isRunning(device_status);

check("status 'running': apply buttons enabled, hint hidden", () => {
  assert.equal(isRunning('running'), true);
  assert.equal(applyDisabled('running', false), false);
  assert.equal(hintShown('running'), false);
});
check("status 'stopped': apply buttons disabled, hint shown", () => {
  assert.equal(isRunning('stopped'), false);
  assert.equal(applyDisabled('stopped', false), true);
  assert.equal(hintShown('stopped'), true);
});
check("a translated status would disable the buttons (the old bug)", () => {
  assert.equal(isRunning('运行中'), false);
  assert.equal(applyDisabled('运行中', false), true);
});

console.log(`\n${n} identity-status tests passed`);
