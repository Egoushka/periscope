// The agent's side of a session: an MCP client for the control plane under test.
// It uses the owner token: an agent token may only open read sessions, and these click.

const url = `http://127.0.0.1:${process.env['E2E_UI_PORT']}/mcp`;

export const site = `http://127.0.0.1:${process.env['E2E_SITE_PORT']}`;
export const presses = async () => Number(await (await fetch(`${site}/presses`)).text());

export interface Answer {
  text: string;
  refused: boolean;
}

export class Agent {
  private connection = '';
  private id = 0;

  static async connect() {
    const agent = new Agent();
    await agent.post('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'ui-e2e', version: '0' } });
    await agent.post('notifications/initialized');
    return agent;
  }

  async call(tool: string, args: Record<string, unknown>): Promise<Answer> {
    const { result, error } = await this.post('tools/call', { name: tool, arguments: args });
    if (error) throw new Error(`${tool}: ${error.message}`);
    return { text: result.content.map((c: { text?: string }) => c.text ?? '').join('\n'), refused: result.isError === true };
  }

  private async post(method: string, params?: unknown): Promise<any> {
    const notification = method.startsWith('notifications/');
    const res = await fetch(url, {
      method: 'POST',
      headers: {
        authorization: `Bearer ${process.env['E2E_OWNER_TOKEN']}`,
        accept: 'application/json, text/event-stream',
        'content-type': 'application/json',
        ...(this.connection ? { 'mcp-session-id': this.connection } : {}),
      },
      body: JSON.stringify({ jsonrpc: '2.0', method, params, ...(notification ? {} : { id: ++this.id }) }),
    });
    const body = await res.text();
    if (!res.ok) throw new Error(`${method}: HTTP ${res.status} ${body}`);
    this.connection ||= res.headers.get('mcp-session-id') ?? '';
    if (notification) return;
    for (const line of body.split('\n')) {
      const json = line.replace(/^data: /, '');
      if (json.startsWith('{')) return JSON.parse(json);
    }
    throw new Error(`${method}: no answer in ${body}`);
  }
}
