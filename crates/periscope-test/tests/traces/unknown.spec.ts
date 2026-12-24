import { test } from '@playwright/test';

test.use({ trace: 'sometimes' });
test('never starts', async () => {});
