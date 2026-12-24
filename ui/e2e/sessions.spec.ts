import { expect, test } from '@periscope/test';
import { closeSession, signIn } from './page.ts';

test('a wrong token is refused and the owner token opens the empty session list', async ({ page }) => {
  await page.goto('/');
  await page.getByLabel('Owner token').fill('not-the-token');
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(page.locator('#token-error')).not.toBeEmpty();
  await expect(page.getByRole('heading', { name: 'Sessions', exact: true })).toHaveCount(0);

  await signIn(page);
  await expect(page.getByText('No sessions yet.')).toBeVisible();
});

test('a session started from the form is listed until it is closed', async ({ page }) => {
  await signIn(page);
  await page.getByRole('link', { name: 'Start one' }).click();
  await page.getByLabel('Engine').selectOption('chromium');
  await page.getByLabel('Purpose').fill('Compare two invoices');
  await page.getByRole('button', { name: 'Start', exact: true }).click();

  await expect(page.getByRole('heading', { name: 'Compare two invoices' })).toBeVisible();
  // The form's default driver is the person.
  await expect(page.locator('.state')).toHaveAttribute('data-state', 'human');

  await page.getByRole('link', { name: 'Sessions', exact: true }).click();
  const card = page.locator('a.card');
  await expect(card).toHaveCount(1);
  await expect(card).toContainText('Compare two invoices');
  await expect(card).toContainText('driver: human');

  await card.click();
  await closeSession(page);
});
