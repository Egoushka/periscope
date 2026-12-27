// An ordinary Playwright spec. periscope-test runs it as it is, imports included.
import { expect, test } from '@playwright/test';

const page_html = `
  <label>Email <input type="email" required></label>
  <button>Join</button>
  <p role="status"></p>
  <script>
    document.querySelector('button').onclick = () => {
      const email = document.querySelector('input').value;
      setTimeout(() => (document.querySelector('p').textContent = 'Welcome, ' + email), 200);
    };
  </script>`;

test.beforeEach(async ({ page }) => {
  await page.setContent(page_html);
});

test('joining greets the person', async ({ page }) => {
  await page.getByLabel('Email').fill('ada@example.com');
  await page.getByRole('button', { name: 'Join' }).click();
  await expect(page.getByRole('status')).toHaveText('Welcome, ada@example.com');
});

test('the form starts empty', async ({ page }) => {
  await expect(page.getByLabel('Email')).toHaveValue('');
  await expect(page.getByRole('status')).toBeEmpty();
});
