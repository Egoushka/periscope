import { expect, test } from '@periscope/test';
import { Agent, presses, site } from './agent.ts';
import { closeSession, expectSiteDrawn, signIn } from './page.ts';

const buttonRef = (snapshot: string) => {
  const ref = /button "Press me" \[ref=(\w+)\]/.exec(snapshot)?.[1];
  if (!ref) throw new Error(`no button in the snapshot:\n${snapshot}`);
  return ref;
};

test('a person watches the agent, takes over, and hands back', async ({ page }) => {
  const agent = await Agent.connect();
  const opened = await agent.call('session_open', { purpose: 'Press the button', policy: 'act', engine: 'chromium' });
  expect(opened.refused, opened.text).toBe(false);
  const session = /session: (\w+)/.exec(opened.text)![1];
  const snapshot = await agent.call('navigate', { session, url: `${site}/` });
  const ref = buttonRef(snapshot.text);

  await signIn(page);
  await page.locator('a.card', { hasText: 'Press the button' }).click();
  const state = page.locator('.state');
  const live = page.getByRole('application');
  const url = page.locator('.url');

  await test.step('the live view shows the page while the agent drives', async () => {
    await expect(state).toHaveAttribute('data-state', 'agent');
    await expect(url).toHaveText(`${site}/`);
    await expect(page.getByText('Take over to use the browser.')).toBeVisible();
    await expectSiteDrawn(page);
  });

  await test.step('the agent can press the button', async () => {
    const answer = await agent.call('click', { session, ref });
    expect(answer.refused, answer.text).toBe(false);
    await expect.poll(presses).toBe(1);
  });

  await test.step('after taking over the person drives and the agent is refused', async () => {
    await page.getByRole('button', { name: 'Take over' }).click();
    await expect(state).toHaveAttribute('data-state', 'human');
    await expect(page.getByText('Take over to use the browser.')).toHaveCount(0);

    const answer = await agent.call('click', { session, ref });
    expect(answer.refused, answer.text).toBe(true);
    expect(await presses()).toBe(1);

    await live.click();
    await expect.poll(presses).toBe(2);
  });

  await test.step('after handing back the agent drives again', async () => {
    await page.getByRole('button', { name: 'Hand back to the agent' }).click();
    await expect(state).toHaveAttribute('data-state', 'agent');
    // What the person did on the page stays theirs: the agent reads nothing there and has to open another one.
    const theirs = await agent.call('snapshot', { session, full: true });
    expect(theirs.text).toContain('withheld');
    expect(theirs.text).not.toContain('Pressed');
    const next = await agent.call('navigate', { session, url: `${site}/next` });
    const answer = await agent.call('click', { session, ref: buttonRef(next.text) });
    expect(answer.refused, answer.text).toBe(false);
    await expect.poll(presses).toBe(3);
  });

  await closeSession(page);
});
