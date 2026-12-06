/**
 * Well-known MCP servers, to fill in the "Add a server" dialog. Addresses and packages are the
 * vendors' own as of late 2026: the admin checks the connection before saving anyway.
 */
export interface CatalogueEntry {
  name: string
  description: string
  /** what the admin should know before adding it */
  note?: string
  kind: 'mcp_http' | 'mcp_stdio'
  url?: string
  command?: string
  args?: string[]
  /** server: the organization's credentials; token / oauth: each person connects their own */
  auth: 'server' | 'token' | 'oauth'
  tokenHelp?: string
  tokenHeader?: string
  /** environment variables (stdio) or headers (URL) to fill in, as `KEY=` / `Name: ` lines */
  secretsTemplate?: string
  approval: 'ask' | 'auto' | 'always'
}

export const MCP_CATALOGUE: CatalogueEntry[] = [
  {
    name: 'GitHub',
    description: 'repositories, issues, pull requests and Actions on GitHub',
    kind: 'mcp_http',
    url: 'https://api.githubcopilot.com/mcp/',
    auth: 'token',
    tokenHelp: 'https://github.com/settings/personal-access-tokens/new',
    note: 'Each person pastes a fine-grained personal access token (GitHub doesn’t let Agora register for OAuth by itself). Append /readonly to the URL for read-only tools.',
    approval: 'ask',
  },
  {
    name: 'GitLab',
    description: 'projects, issues, merge requests and pipelines on GitLab',
    kind: 'mcp_http',
    url: 'https://gitlab.com/api/v4/mcp',
    auth: 'oauth',
    note: 'For a self-managed GitLab, use https://<your host>/api/v4/mcp (GitLab 18.6 or newer, MCP server enabled).',
    approval: 'ask',
  },
  {
    name: 'Atlassian',
    description: 'Jira issues and Confluence pages',
    kind: 'mcp_http',
    url: 'https://mcp.atlassian.com/v1/mcp',
    auth: 'oauth',
    note: 'Atlassian Cloud only. A site admin may have to allow the Atlassian Rovo MCP server first.',
    approval: 'ask',
  },
  { name: 'Notion', description: 'pages and databases in Notion', kind: 'mcp_http', url: 'https://mcp.notion.com/mcp', auth: 'oauth', approval: 'ask' },
  { name: 'Linear', description: 'issues, projects and cycles in Linear', kind: 'mcp_http', url: 'https://mcp.linear.app/mcp', auth: 'oauth', approval: 'ask' },
  { name: 'Sentry', description: 'errors, issues and releases in Sentry', kind: 'mcp_http', url: 'https://mcp.sentry.dev/mcp', auth: 'oauth', approval: 'ask' },
  {
    name: 'Stripe',
    description: 'customers, payments, invoices and subscriptions in Stripe',
    kind: 'mcp_http',
    url: 'https://mcp.stripe.com',
    auth: 'token',
    tokenHelp: 'https://dashboard.stripe.com/apikeys',
    note: 'Each person pastes a restricted API key with only the permissions models should have.',
    approval: 'always',
  },
  {
    name: 'Hugging Face',
    description: 'models, datasets, Spaces and papers on the Hugging Face Hub',
    kind: 'mcp_http',
    url: 'https://huggingface.co/mcp',
    auth: 'token',
    tokenHelp: 'https://huggingface.co/settings/tokens',
    approval: 'ask',
  },
  {
    name: 'Context7',
    description: 'current documentation and code examples of programming libraries',
    kind: 'mcp_http',
    url: 'https://mcp.context7.com/mcp',
    auth: 'server',
    secretsTemplate: 'CONTEXT7_API_KEY: ',
    note: 'Works without a key at a low rate limit; an API key of the organization raises it.',
    approval: 'auto',
  },
  {
    name: 'Microsoft Learn',
    description: 'Microsoft’s official documentation (Azure, .NET, Microsoft 365, …)',
    kind: 'mcp_http',
    url: 'https://learn.microsoft.com/api/mcp',
    auth: 'server',
    approval: 'auto',
  },
  {
    name: 'Grafana',
    description: 'dashboards, metrics (Prometheus), logs (Loki) and alerts in Grafana',
    kind: 'mcp_stdio',
    command: 'mcp-grafana',
    args: [],
    auth: 'server',
    secretsTemplate: 'GRAFANA_URL=https://grafana.example.com\nGRAFANA_SERVICE_ACCOUNT_TOKEN=',
    note: 'Install mcp-grafana on the Agora server (github.com/grafana/mcp-grafana). Give the service account the Viewer role.',
    approval: 'ask',
  },
  {
    name: 'Playwright browser',
    description: 'a headless browser on the server: open pages, click, fill in forms, take screenshots',
    kind: 'mcp_stdio',
    command: 'npx',
    args: ['-y', '@playwright/mcp@latest', '--headless', '--isolated'],
    auth: 'server',
    note: 'Runs on the Agora server and reaches what it reaches, internal addresses included.',
    approval: 'always',
  },
]
