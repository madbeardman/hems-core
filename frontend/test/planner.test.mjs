import test from 'node:test';
import assert from 'node:assert/strict';
import { plannerUsage, plannerDemandLabel } from '../src/model.mjs';

test('every planner rating maps to the requested colour and description', () => {
  const expected = [
    ['green', 'Very light'], ['green', 'Very light'], ['green', 'Very light'],
    ['lime', 'Light'], ['lime', 'Light'], ['yellow', 'Moderate'], ['yellow', 'Moderate'],
    ['orange', 'Heavy'], ['orange', 'Heavy'], ['red', 'Very heavy'], ['red', 'Very heavy'],
  ];
  for (const [rating, [colour, label]] of expected.entries()) {
    assert.deepEqual(plannerUsage(rating), { max: [2, 2, 2, 4, 4, 6, 6, 8, 8, 10, 10][rating], colour, label });
  }
});

test('an unset or invalid rating never appears as zero', () => {
  for (const value of [null, undefined, '', '0', -1, 1.5, 11]) {
    assert.deepEqual(plannerUsage(value), { colour: 'grey', label: 'Not set' });
  }
  assert.equal(plannerUsage(0).label, 'Very light');
});

test('planner presents the server estimate to one decimal and hides missing demand', () => {
  assert.equal(plannerDemandLabel(11.5), '11.5 kWh');
  assert.equal(plannerDemandLabel(8), '8.0 kWh');
  assert.equal(plannerDemandLabel(0), '0.0 kWh');
  for (const value of [null, undefined, '8.5', NaN, Infinity]) {
    assert.equal(plannerDemandLabel(value), '');
  }
});
