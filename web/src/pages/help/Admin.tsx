import { useQuery } from '@tanstack/react-query'
import { Link } from 'react-router-dom'
import { api } from '../../api'
import { Code, Options, Section, serverAddress } from './parts'

interface AuthProvider {
  id: string
  name: string
  type: string
}

/** Accounts, roles and single sign-on. */
export function SignIn() {
  const base = serverAddress()
  const configured = useQuery({
    queryKey: ['auth-providers'],
    queryFn: async () => {
      const v = await api.get<AuthProvider[] | { providers: AuthProvider[] }>('/auth/providers')
      return Array.isArray(v) ? v : (v.providers ?? [])
    },
  })
  const list = configured.data ?? []
  return (
    <>
      <p className="muted">
        People sign in with a local password, through your identity provider, or both. Sign-in providers are part of the server's configuration, not of the admin pages: the server reads them when it starts.
      </p>
      <Section title="Accounts and roles">
        <p>
          <Link to="/admin/users">Users</Link> lists everyone; you can create accounts by hand, change roles, set a budget for one person, reset a password and deactivate an account.
        </p>
        <Options
          head={['Role', 'May']}
          rows={[
            ['owner', 'Everything an admin may. The account created on the first visit.'],
            ['admin', 'Manage models, people, groups, settings and Agora Desktop.'],
            ['auditor', 'Read the audit log, usage and conversations. Changes nothing. Opening a conversation is recorded.'],
            ['member', 'Chat, with the models and features their groups allow.'],
          ]}
        />
      </Section>

      <Section title="Single sign-on: how to set it up">
        <p className="no-print">
          On this server now:{' '}
          {list.length === 0 ? <span className="badge">no sign-in provider configured</span> : list.map((p) => <span key={p.id} className="badge accent" style={{ marginRight: 4 }}>{p.name} ({p.type})</span>)}
        </p>
        <ol>
          <li>Register Agora as an application with your identity provider (the sections below say how, per kind).</li>
          <li>
            Describe the providers as a JSON list and give it to the server in <code>AGORA_AUTH_PROVIDERS</code>, or in a file named by <code>AGORA_AUTH_PROVIDERS_FILE</code> (for example a mounted secret). Each entry has a <code>type</code> and an <code>id</code> of your choice; the id appears in the addresses below.
          </li>
          <li>Set <code>AGORA_BASE_URL</code> to the address people use (here: <code>{base}</code>). Redirect addresses are built from it. Behind HTTPS also set <code>AGORA_SECURE_COOKIES=true</code>.</li>
          <li>Restart the server. A mistake in the list stops it from starting, with a message that names the entry.</li>
          <li>The sign-in page then shows a button per provider. To allow only single sign-on, set <code>AGORA_DISABLE_PASSWORD_LOGIN=true</code> (keep one working provider first).</li>
        </ol>
        <p style={{ marginBottom: 0 }}>Several providers can be configured at once.</p>
      </Section>

      <Section id="oidc" title="OpenID Connect (OAuth 2.0): Microsoft Entra ID, Google, GitLab, Okta, Keycloak, Authentik …">
        <p>
          Register a web application with the provider, with this <b>redirect URI</b> (replace <code>&lt;id&gt;</code> with the entry's id):
        </p>
        <Code>{`${base}/api/auth/sso/<id>/callback`}</Code>
        <p>Take the client id and client secret it gives you. Then one entry per provider:</p>
        <Code>{`[
  { "type": "oidc", "id": "entra", "preset": "microsoft", "tenant": "<tenant id>",
    "clientId": "…", "clientSecret": "…", "syncGroups": true, "groupsClaim": "groups" },

  { "type": "oidc", "id": "google", "preset": "google",
    "clientId": "…", "clientSecret": "…", "allowedDomains": ["example.com"] },

  { "type": "oidc", "id": "keycloak", "name": "Company login",
    "issuer": "https://sso.example.com/realms/acme",
    "clientId": "agora", "clientSecret": "…" }
]`}</Code>
        <Options
          head={['Field', 'Meaning']}
          rows={[
            [<code>preset</code>, <><code>microsoft</code>, <code>google</code> or <code>gitlab</code>: the provider's addresses are known. Without a preset give <code>issuer</code>.</>],
            [<code>issuer</code>, 'The provider’s issuer address, for any other OpenID Connect provider (Okta, Keycloak, Authentik, …). Agora reads the rest from its discovery document.'],
            [<code>tenant</code>, 'Microsoft only, and required: your tenant’s id. Sign-in for any Microsoft account ("common") is not supported.'],
            [<><code>clientId</code>, <code>clientSecret</code></>, 'From the application you registered.'],
            [<code>scopes</code>, 'More scopes to ask for, if your provider needs them for the e-mail address or the groups.'],
            [<code>groupsClaim</code>, <>The claim that holds the person's groups (often <code>groups</code>; with Entra, <code>groups</code> or <code>roles</code>). Used with <code>syncGroups</code>.</>],
          ]}
        />
        <p style={{ marginBottom: 0 }}>
          For Google and Microsoft alone there are shortcuts without JSON: <code>AGORA_GOOGLE_CLIENT_ID</code>, <code>AGORA_GOOGLE_CLIENT_SECRET</code>, <code>AGORA_GOOGLE_ALLOWED_DOMAINS</code>, and <code>AGORA_MICROSOFT_CLIENT_ID</code>, <code>AGORA_MICROSOFT_CLIENT_SECRET</code>, <code>AGORA_MICROSOFT_TENANT</code>, <code>AGORA_MICROSOFT_ALLOWED_DOMAINS</code>.
        </p>
      </Section>

      <Section id="github" title="GitHub">
        <p>
          Create an OAuth app (GitHub → Settings → Developer settings → OAuth Apps) with the callback <code>{base}/api/auth/sso/&lt;id&gt;/callback</code>.
        </p>
        <Code>{`{ "type": "github", "id": "github", "clientId": "…", "clientSecret": "…", "allowedOrgs": ["acme"] }`}</Code>
        <p style={{ marginBottom: 0 }}>
          <code>allowedOrgs</code> admits only members of those organizations. For GitHub Enterprise Server add <code>apiUrl</code> and <code>webUrl</code>.
        </p>
      </Section>

      <Section id="ldap" title="LDAP and Active Directory">
        <p>People enter their directory user name and password on Agora's sign-in page; Agora checks them against the directory.</p>
        <Code>{`{ "type": "ldap", "id": "ad", "url": "ldaps://dc.example.com:636",
  "baseDn": "dc=example,dc=com",
  "bindDn": "cn=agora,ou=services,dc=example,dc=com", "bindPassword": "…",
  "syncGroups": true }`}</Code>
        <Options
          head={['Field', 'Meaning']}
          rows={[
            [<code>url</code>, <><code>ldaps://host:636</code>, or <code>ldap://host:389</code> with <code>"startTls": true</code>.</>],
            [<><code>bindDn</code>, <code>bindPassword</code></>, 'A service account that may search for users. Without it the search is anonymous.'],
            [<code>baseDn</code>, 'Where users are searched.'],
            [<code>userFilter</code>, <>How a user is found; <code>{'{username}'}</code> is replaced. By default uid, mail or sAMAccountName.</>],
            [<><code>emailAttribute</code>, <code>nameAttribute</code>, <code>idAttribute</code>, <code>groupAttribute</code></>, 'The attributes to read, when yours differ from the usual ones.'],
          ]}
        />
      </Section>

      <Section id="saml" title="SAML 2.0">
        <p>
          SAML needs a server built with it (the Docker image built with <code>--build-arg FEATURES=saml</code>). Give your identity provider these addresses:
        </p>
        <Options
          head={['', 'Address']}
          rows={[
            ['Assertion consumer service (ACS)', <code>{base}/api/auth/sso/&lt;id&gt;/acs</code>],
            ['Entity id and metadata of Agora', <code>{base}/api/auth/sso/&lt;id&gt;/metadata</code>],
          ]}
        />
        <Code>{`{ "type": "saml", "id": "corp", "name": "Company login",
  "idpMetadataUrl": "https://idp.example.com/metadata", "syncGroups": true }`}</Code>
        <p style={{ marginBottom: 0 }}>
          <code>idpMetadataXml</code> takes the metadata inline instead; <code>emailAttribute</code>, <code>nameAttribute</code> and <code>groupsAttribute</code> name the attributes when they differ.
        </p>
      </Section>

      <Section id="rules" title="Who gets in: domains, new accounts, groups">
        <p>These fields work on every kind of provider:</p>
        <Options
          head={['Field', 'Meaning']}
          rows={[
            [<code>allowedDomains</code>, 'Only e-mail addresses in these domains may sign in. The address must be one the provider vouches for (see trustEmail).'],
            [<code>autoCreate</code>, 'Create an account at a person’s first sign-in. On by default for your own directory (LDAP, SAML, a Microsoft tenant, your own issuer) and for public providers once allowedDomains or allowedOrgs restrict them; otherwise off, and only people who already have an account get in.'],
            [<code>defaultRole</code>, <>Role of accounts created this way: <code>member</code> (default) or <code>auditor</code>.</>],
            [<code>syncGroups</code>, 'Mirror the person’s groups from the provider into Agora’s groups at every sign-in. Model access, budgets and Desktop features can then follow your directory.'],
            [<code>trustEmail</code>, 'Accept e-mail addresses the provider doesn’t mark as verified. Already the case for LDAP, SAML and a single Microsoft tenant; off for other providers.'],
            [<code>name</code>, 'The text on the sign-in button.'],
          ]}
        />
        <ul>
          <li>A person who already has an account with the same verified e-mail address is linked to it at their first single sign-on.</li>
          <li>Group membership changes when the person signs in again, not before.</li>
          <li>Someone removed from your directory can no longer sign in, but their account, API tokens and signed-in desktop devices remain until you deactivate the account under <Link to="/admin/users">Users</Link>.</li>
          <li>There is no SCIM: accounts are created at sign-in, not pushed by the identity provider.</li>
        </ul>
      </Section>
    </>
  )
}

/** Groups, model access, budgets. */
export function Access() {
  return (
    <>
      <Section title="Groups">
        <p style={{ marginBottom: 0 }}>
          <Link to="/admin/groups">Groups</Link> are how you say who gets what. A group has members and, optionally, a monthly budget per member. Groups can come from your identity provider (see single sign-on) or be made here. A model, a Desktop feature and a local connector can each be open to everyone or to chosen groups.
        </p>
      </Section>
      <Section title="Who may use which model">
        <ul>
          <li>Each model under <Link to="/admin/models">Models</Link> is open to everyone or to selected groups. People only see the models they may use.</li>
          <li>A model can carry instructions of its own, a default effort and a description that people see in the model picker.</li>
          <li>The default model for new chats, and a model for writing chat titles, are under <Link to="/admin/settings">Settings</Link>.</li>
        </ul>
      </Section>
      <Section title="Budgets and limits">
        <Options
          head={['Limit', 'Where']}
          rows={[
            ['Monthly budget for one person (USD)', <>the person, under <Link to="/admin/users">Users</Link></>],
            ['Monthly budget per member of a group', <Link to="/admin/groups">Groups</Link>],
            ['Default monthly budget for everyone', <Link to="/admin/settings">Settings</Link>],
            ['Requests per minute, per person', <Link to="/admin/settings">Settings</Link>],
          ]}
        />
        <ul>
          <li>The most specific budget wins: the person's own, else the highest of their groups, else the default.</li>
          <li>It is checked before each message. When the month's cost reaches it, the next message is refused and says why.</li>
          <li>Cost comes from the prices on each model. Claude's list prices are filled in; set your own for other models, or leave them at zero for hardware of your own.</li>
          <li><Link to="/admin/usage">Usage</Link> shows cost and tokens per day, person, model and group, with a CSV export.</li>
        </ul>
      </Section>
      <Section title="Sub-agents">
        <p>
          Under <Link to="/admin/settings">Settings</Link>: whether models may hand parts of the work to sub-agents, how many may run at once per person, how many levels deep sub-agents may start their own, whether the model that starts one may choose its model and effort (among the models the person may use, by price and description, so say in a model's description what it is good at), and the kinds of sub-agents you define (a name, what it is for, instructions, a model of its own, only the tools that read). A sub-agent with a chat of its own is an ordinary chat of the person: it has their tools and permissions, asks them before what needs their confirmation, is audited and counts towards their budget. One that runs in the background reports into the chat that started it when it is done. In cloud environments a sub-agent can work in a git worktree of its own, on a branch <code>agent/…</code>.
        </p>
      </Section>
      <Section title="What people are told">
        <p style={{ marginBottom: 0 }}>
          Under <Link to="/admin/settings">Settings</Link>: instructions that every model gets, a notice shown under the message box (for example what must not be entered), and whether people may give a chat instructions of their own. The same switch decides whether the instructions of people's projects reach the model; a project's files always do.
        </p>
      </Section>
    </>
  )
}

/** Web search and knowledge sources. */
export function Sources() {
  return (
    <>
      <Section title="Web search">
        <p>Set up under <Link to="/admin/settings">Settings</Link>. With it, people get a Web search toggle, and the model decides when to search and which pages to read.</p>
        <Options
          head={['Engine', 'What you need']}
          rows={[
            ['SearXNG', 'The address of your own SearXNG instance. Nothing is sent to a search company by Agora.'],
            ['Brave Search API', 'An API key'],
            ['Serper (Google results)', 'An API key from serper.dev'],
            ['Tavily', 'An API key'],
            ['Claude’s own web search', 'Nothing more: Claude models search at Anthropic. Can be used instead of an engine for those models.'],
          ]}
        />
        <ul>
          <li><b>Reading pages</b> can be switched off, leaving search results only.</li>
          <li>A <b>block list</b> of domains applies to searches and page reads.</li>
          <li>Addresses in private networks are never opened, also not through redirects, unless the server is started with <code>AGORA_FETCH_ALLOW_PRIVATE=true</code>.</li>
          <li>Every search and page read is recorded under <Link to="/admin/web">Web activity</Link>: who, in which chat, the query or address, the results.</li>
        </ul>
      </Section>
      <Section id="speech" title="Speech: dictation and reading aloud">
        <p>Set up under <Link to="/admin/settings">Settings</Link>, each of the two on its own. People get a microphone in the message box and a speaker under every answer.</p>
        <Options
          head={['Choice', 'What it means']}
          rows={[
            ['Off', 'The button isn’t shown.'],
            ['The browser', <>Nothing to set up and no cost. <b>Reading aloud</b> uses the voices of the person's computer, and nothing leaves it. <b>Dictation</b> uses the browser's speech recognition: Chrome sends the audio to Google, Edge to Microsoft, Safari to Apple; Firefox has none. Agora sees nothing of it, so it is neither metered nor recorded (the message that is sent afterwards is, like any other).</>],
            ['A speech service', <>An OpenAI-compatible provider you connect under <Link to="/admin/models">Models</Link>: OpenAI (<code>whisper-1</code>, <code>gpt-4o-mini-transcribe</code>; <code>tts-1</code>, <code>gpt-4o-mini-tts</code>), or a server in your own network such as Speaches or LocalAI (Whisper for dictation, Kokoro or Piper for voices). The audio and the text pass through this server.</>],
          ]}
        />
        <ul>
          <li><b>Cost:</b> enter the price per minute of audio and per million characters read. Each request is a line under <Link to="/admin/usage">Usage</Link> and counts toward the person's budget; with a used-up budget, speech is refused like messages are.</li>
          <li><b>Records:</b> with a speech service, the audit log has <code>speech.transcribed</code> (length, and the text if the log keeps texts) and <code>speech.read</code> (the answer, the voice, the number of characters). Recordings are not stored.</li>
          <li><b>Voices:</b> list the ones people may choose, as the service names them. People pick theirs under Settings &amp; usage.</li>
          <li>The microphone needs <code>https</code> (or <code>localhost</code>): browsers refuse it on plain <code>http</code>.</li>
          <li>The default is reading aloud by the browser and no dictation.</li>
        </ul>
      </Section>
      <Section title="Knowledge sources (WikiCraft)">
        <ol>
          <li><Link to="/admin/settings">Settings</Link> → Knowledge sources → add the wiki's address and a line on what is in it.</li>
          <li>Everyone connects it once for themselves under Settings &amp; usage, with a read-only API token they create in the wiki.</li>
          <li>The message box then has a toggle with the wiki's name. With it on, the model searches the wiki and cites the pages.</li>
        </ol>
        <p style={{ marginBottom: 0 }}>
          Because each person uses their own token, the wiki's permissions apply to every search: a model never sees a page its user couldn't open. For search by meaning and not only by words, set up embeddings in the wiki.
        </p>
      </Section>
    </>
  )
}

/** MCP servers of the organization. */
export function McpServers() {
  return (
    <>
      <p className="muted">
        Model Context Protocol servers give models the tools of your services: a ticket system, a CRM, a database, an internal API. Under{' '}
        <Link to="/admin/mcp">MCP servers</Link> you add the servers the Agora server connects to; their tools are then available in every chat of the people
        you grant them to, in the web app too.
      </p>
      <Section title="Adding a server">
        <Options
          head={['Setting', 'What it decides']}
          rows={[
            ['Kind', 'An MCP server at a URL (streamable HTTP), or a program the Agora server starts (a command and its arguments; it has to be installed on the server).'],
            ['Headers or environment', 'Credentials such as Authorization: Bearer … or API_KEY=…. Stored encrypted and never shown again; Replace sets new ones.'],
            ['Tools', 'Check the connection lists what the server offers. Allow all of its tools (also ones it adds later) or only the ones you tick.'],
            ['Before a tool runs', 'The person allows each call in the chat (Allow / Decline under the call), or calls run without asking.'],
            ['With which models', "Every model, or only the ones you tick (say, write tools only for your most capable model). With other models its tools aren't offered at all, and the chat doesn't show them."],
            ['Who may use it', 'Everyone, or chosen groups. Switching it off or withdrawing it stops calls at once, also in an answer being written.'],
          ]}
        />
        <p>
          <strong>Add a server</strong> first offers a catalogue of well-known servers (GitHub, GitLab, Atlassian, Notion, Linear, Sentry, Stripe, Hugging Face,
          documentation servers, Grafana, a Playwright browser) with their address, sign-in and a sensible confirmation setting filled in; everything stays
          editable, and <em>Check the connection</em> shows whether the address is still right.
        </p>
      </Section>
      <Section title="People's own sign-in">
        <p>For a server at a URL, <em>Sign-in</em> decides whose account the calls use:</p>
        <Options
          head={['Sign-in', 'How it works']}
          rows={[
            ["The organization's credentials", 'The headers you enter, shared by everyone who may use the server (as before).'],
            ['Each person pastes a token', 'People paste a token of their own (e.g. a personal access token) under Settings → Tools of your services; Agora checks it by connecting. You choose the header it is sent in (Authorization: Bearer by default) and may link the page where people create one.'],
            ['Each person signs in (OAuth)', "People click Sign in and log in at the service. Agora follows the MCP authorization spec: it finds the service's authorization server, registers itself there (dynamic client registration) unless you enter a client ID and secret, uses PKCE, and renews access tokens when they run out. Register Agora with the redirect URI {base URL}/api/mcp/oauth/callback when you enter a client ID."],
          ]}
        />
        <ul>
          <li>Calls then act with each person's own permissions at the service. A person sees the server's tools in the chat once they have connected it.</li>
          <li>Tokens are stored encrypted per person; people disconnect under Settings. Changing a server's address or its way of signing in signs everyone out of it.</li>
          <li><em>Check the connection</em> uses your own sign-in: save the server, connect it under Settings, then check again (or type the tool names).</li>
          <li>Connecting and disconnecting are in the audit log (mcp.connected, mcp.disconnected).</li>
        </ul>
      </Section>
      <Section title="In the chat">
        <ul>
          <li>People with at least one server get a toggle in the message box (the server's name, or Tools), on by default; it needs a model that can use tools.</li>
          <li>Each call shows in the answer with its input and output. A call that waits for the person shows Allow and Decline; without an answer it lapses after ten minutes.</li>
          <li>An answer may make at least 20 tool calls when these tools are offered.</li>
        </ul>
      </Section>
      <Section title="What to keep in mind">
        <ul>
          <li>With the organization's credentials, everyone who may use a server acts with them, not their own. Give it an account with only the access those people should have, and grant it to the groups that need it.</li>
          <li>A program runs on the Agora server as its user, in a folder of its own, with none of the server's environment besides PATH, HOME, locale and proxy settings. Start the server with <code>AGORA_MCP_STDIO=false</code> to allow servers at a URL only.</li>
          <li>What a tool returns goes to the model as it is; a server that returns text from outside (mails, web pages) can try to steer the model. Have people confirm calls that change things.</li>
          <li>Every call is listed under Tool activity on the same page and in the audit log (mcp.tool, and mcp.decision for Allow and Decline).</li>
          <li>For MCP servers on people's own computers (local files, desktop applications), use local connectors of Agora Desktop instead.</li>
        </ul>
      </Section>
    </>
  )
}

/** Audit and retention. */
export function Audit() {
  return (
    <>
      <Section title="What is recorded">
        <ul>
          <li>Sign-ins and failed sign-ins; every message and answer; web searches and page reads; knowledge searches; API calls; tool calls on people's computers; every administrative change.</li>
          <li>For messages and answers you choose under <Link to="/admin/settings">Settings</Link> between the full text and metadata only (model, size, tokens, cost).</li>
          <li><Link to="/admin/audit">Audit log</Link> has filters and exports (CSV, JSONL).</li>
        </ul>
      </Section>
      <Section title="Why it can be trusted">
        <p>
          Each event's hash covers its content and the hash of the event before it, and the database refuses to change or delete events. A gap or a changed event breaks the chain. The Administration overview checks it and says whether it is intact; from a terminal:
        </p>
        <Code>{'agora verify-audit        # exits with an error when the chain is broken'}</Code>
      </Section>
      <Section title="Auditors and retention">
        <ul>
          <li>The <b>auditor</b> role reads the audit log, usage and conversations and changes nothing. Opening someone's conversation is itself an audit event.</li>
          <li>A chat its owner deletes disappears for them and stays available to auditors for the retention period you set.</li>
          <li>Projects leave events too: made, changed, shared (with whom), files added and removed, deleted. An auditor who opens a conversation sees the conversation, not the project's files the model was given with it.</li>
          <li>Retention of chats and of audit events is set under <Link to="/admin/settings">Settings</Link>.</li>
        </ul>
      </Section>
    </>
  )
}

/** Agora Desktop, for administrators. */
export function DesktopAdmin() {
  return (
    <>
      <p className="muted">
        Agora Desktop lets a model act on a person's computer. Nothing of it is available until you grant it, under <Link to="/admin/desktop">Desktop</Link>.
      </p>
      <Section title="What you grant">
        <Options
          head={['Feature', 'What it decides']}
          rows={[
            ['Agora Desktop', 'Who may sign in with the app at all (nobody at first). Tool calls per answer, seconds a tool may take, sub-agents, slash commands.'],
            ['Code in dev containers', 'Who gets file and command tools. The container images projects may use, the default image, whether containers reach the network, whether the person confirms commands and file changes, how long a command may run.'],
            ['Browser', 'Who gets the browser tools. Allowed and blocked sites. Whether the person confirms clicks and typing.'],
            ['SSH bridge', 'Whose models may run commands over SSH from the person’s computer, on hosts the server and cloud environments don’t reach. Which hosts, and whether the person confirms commands. It only works while the person has the bridge open in the app; they see every command there and can end it. A bridge that runs without asking gives whoever uses that person’s Agora account the reach of their SSH keys while it is open.'],
            ['Share models', 'Who may offer models of their own computer to everyone in Agora: models of Ollama, and model servers Agora Desktop starts when their model is asked for (chat, and, where you tick them, speech, pictures and videos, which become the speech, picture and video tools). Such a model appears under Models as shared from that computer, and people can choose it only while the computer is on and its app is connected. Other people’s messages to it are processed on that person’s computer. You can rename it, limit it to groups or turn it off like any other model; which models are shared is chosen in the app.'],
            ['Local connectors', 'Programs the app may start, or addresses it may reach, on the computer (Model Context Protocol servers). Which of their tools models get, whether calls are confirmed, and for which groups.'],
          ]}
        />
        <p style={{ marginBottom: 0 }}>Each feature goes to nobody, to everyone or to chosen groups. A change reaches connected apps at once, and a tool that was withdrawn is no longer run, even in an answer that is being written.</p>
      </Section>
      <Section title="Slash commands">
        <p style={{ marginBottom: 0 }}>
          In the Agora Desktop card you define commands for everyone: a name, a line on what it does, and the prompt it stands for (<code>$ARGUMENTS</code> is what the person types after the name). You can also turn off commands that people keep in files of their own.
        </p>
      </Section>
      <Section title="Devices and what happened on them">
        <ul>
          <li><b>Devices</b> lists every signed-in computer with its owner; you can sign any of them out. People see and sign out their own under Settings &amp; usage.</li>
          <li><b>Tool activity</b> lists every call a model made on someone's computer: who, which computer, which tool with which input, how it ended. The same goes into the audit log.</li>
        </ul>
      </Section>
      <Section title="What is enforced where">
        <ul>
          <li><b>The server</b> offers a model only the tools its user was granted, only for messages sent from that person's app (the SSH bridge: from any of their clients, while they have it open in the app), and refuses blocked sites and hosts before a call leaves.</li>
          <li><b>The app</b> checks each call against the same rules again, asks the person where you want a confirmation, and keeps to the allowed images and sites on the computer. A changed app could skip the questions on its own computer.</li>
          <li>A connector's settings are sent to the apps of the people it is granted to: don't put secrets in them.</li>
        </ul>
      </Section>
      <Section title="Known weaknesses">
        <ul>
          <li>A device's sign-in is a full sign-in for its owner. Sign out lost computers under Devices.</li>
          <li>The browser is driven through a local debugging port that other programs on the computer can reach. Don't grant code with network access and the browser together to people who open untrusted projects.</li>
          <li>A project's own setup command (<code>postCreateCommand</code>) runs when its container is created, without a confirmation.</li>
          <li>Sites are checked after a page has loaded; a redirect can reach a blocked site for a moment.</li>
        </ul>
      </Section>
    </>
  )
}

/** Cloud environments, for administrators. */
export function CloudAdmin() {
  return (
    <>
      <p className="muted">
        Cloud environments are virtual machines that Agora runs on this server with QEMU: one per person, or as many as you allow, which people can share with each other. Models work on code in
        them with the same tools as in Agora Desktop's dev containers. Nobody has one until you grant it, under <Link to="/admin/cloud">Cloud</Link>.
      </p>
      <Section title="What the server needs">
        <ul>
          <li>QEMU: <code>qemu-system-x86_64</code> (or <code>qemu-system-aarch64</code>) and <code>qemu-img</code> (on Debian and Ubuntu: <code>apt install qemu-system-x86 qemu-utils</code>).</li>
          <li>Access to <code>/dev/kvm</code> for the user Agora runs as (the <code>kvm</code> group; in a container: <code>--device /dev/kvm</code>). Without it, <code>AGORA_CLOUD_ACCEL=kvm:tcg</code> emulates the processor: it works, but slowly.</li>
          <li>Memory and disk for the environments that run at once. A disk only takes the space of what was written to it, but can grow to its full size.</li>
          <li>A system image, chosen from a list: Ubuntu 26.04 (the default) or 24.04, Debian 13, Fedora 44, AlmaLinux 10 or Rocky Linux 10, downloaded once to <code>AGORA_CLOUD_DIR/images</code>. Under <b>Other</b> give the URL of another cloud image (qcow2 or raw, with cloud-init and systemd) or a path on the server; older releases (Debian 12, Ubuntu 22.04, EL 9) don't work because their C library is too old for the runner. Give a SHA-256 to have the download checked. At its first boot an environment installs git (before anything else, so a project's repository can be cloned right away) and then the usual development tools: compilers (gcc, make, cmake), Python with pip and venv, Node.js with npm, yarn and pnpm, ripgrep, fd, jq, zip and sqlite; the log is <code>/var/log/agora-setup.log</code> in the environment. Without network access nothing is installed.</li>
          <li>
            <b>App ports:</b> every folder of an environment (a project's, or the one of chats without a project) gets a port of the server from{' '}
            <code>AGORA_CLOUD_PORTS</code> (8401–8499), for good. It leads to port 443 in the environment (its owner can change that on its page), so a web app or a Docker
            container started there opens at <code>https://&lt;the server's tailnet name&gt;:&lt;port&gt;/</code>. Agora publishes the ports with <code>tailscale serve</code> when
            its base URL is a <code>ts.net</code> name (the user it runs as must be Tailscale's operator: <code>sudo tailscale set --operator=$USER</code>): HTTPS with the
            machine's certificate, only for the tailnet, and without any sign-in of Agora's. Without Tailscale they are only on <code>127.0.0.1</code> of the server.
          </li>
          <li>
            <b>Terminal:</b> each machine's serial console (a login prompt) is a socket that the owner opens in the browser; it is also written to the console log.
            The <code>agora</code> user gets a password, made by Agora per environment, kept encrypted, and set in the machine at every start. Opening the terminal
            and making a new password are recorded (<code>cloud.terminal</code>, <code>cloud.password</code>).
          </li>
          <li>Agora puts itself into each machine as its runner (through a seed disk read by cloud-init): there is no SSH and no network connection between the server and the machines, only a serial port.</li>
        </ul>
      </Section>
      <Section title="What you set">
        <Options
          head={['Setting', 'What it decides']}
          rows={[
            ['Who', 'Nobody, everyone, or chosen groups. Withdrawn access stops the tools at once, even in an answer that is being written.'],
            ['Size', 'Processors, memory and disk of every environment, applied when it starts (a disk only grows), and how many may run at once. Running ones with an older size are marked under Environments, where one click restarts them.'],
            ['Network', 'Whether environments reach the network (user-mode networking: out to the internet and your network; from outside only the app ports reach in).'],
            ['Confirmations', 'Whether people allow each command and file change in the chat.'],
            ['Stopping', 'After how many minutes without use an environment stops, and whether people may keep theirs running.'],
            ['Cleaning up', 'After how many days without use the owner is asked whether it is still needed, and how many days later it is deleted without an answer.'],
            ['How many', 'Environments per person (1 unless you raise it), and how many of one person\'s may run at once. Under Per person you give single people another number, from 0 (they only work in what others share with them) to 50. Lowering a number deletes nothing: people keep what they have and can\'t make more.'],
            ['Sharing', 'Whether people may share an environment of theirs with everyone or with groups. Turned off, shared ones are their owners\' alone again until it is turned back on.'],
          ]}
        />
      </Section>
      <Section title="Server settings">
        <Options
          head={['Variable', 'Meaning (default)']}
          rows={[
            [<code>AGORA_CLOUD_DIR</code>, 'Where images and disks are kept (./data/cloud). Keep the path short: sockets live in it'],
            [<code>AGORA_CLOUD_ACCEL</code>, 'kvm, tcg (emulation) or kvm:tcg (KVM where it can be used) (kvm)'],
            [<code>AGORA_CLOUD_GPU</code>, "The server's graphics card, shared with the environments for OpenGL and Vulkan (not CUDA): auto (when Agora's user may use a render node in /dev/dri and QEMU has its OpenGL parts), none, or the render node (auto)"],
            [<><code>AGORA_QEMU</code>, <code>AGORA_QEMU_IMG</code></>, 'The QEMU programs (qemu-system-<architecture>, qemu-img)'],
            [<code>AGORA_CLOUD_PORTS</code>, "The server's ports for the environments' apps, one per folder (8401-8499; empty: none)"],
            [<code>AGORA_CLOUD_PUBLISH</code>, 'How they are reached: tailscale (tailscale serve, HTTPS on the tailnet name), none (127.0.0.1 only) or auto (tailscale with a ts.net base URL)'],
            [<code>AGORA_CLOUD_FIRMWARE</code>, 'UEFI firmware, needed on ARM servers (e.g. /usr/share/AAVMF/AAVMF_CODE.fd)'],
          ]}
        />
      </Section>
      <Section title="What is recorded">
        <ul>
          <li>Every call goes into <Link to="/admin/desktop">Tool activity</Link> (as on a cloud environment) and into the audit log (<code>cloud.tool</code>), like the desktop app's.</li>
          <li>Creating, starting, stopping, keeping, the question whether it is needed, and deleting are audit events (<code>cloud.*</code>), also when Agora does them by itself.</li>
          <li>Under <Link to="/admin/cloud">Cloud</Link> you see every environment with its owner, state and disk, and can stop or delete any of them.</li>
        </ul>
      </Section>
      <Section title="Known weaknesses">
        <ul>
          <li>Machines run on the server that started them: with several replicas of Agora, run them on one, or give each its own cloud folder.</li>
          <li>A person can do anything in their own machine (it has <code>sudo</code>), including what the network allows: decide on network access with that in mind.</li>
          <li>Everyone an environment is shared with works in it with the same files and the same SSH key, and can do anything in it (<code>sudo</code>).</li>
        </ul>
      </Section>
    </>
  )
}

/** Running the server. */
export function Server() {
  return (
    <>
      <Section title="Starting it">
        <p>With Docker:</p>
        <Code>{`export AGORA_DB_PASSWORD=$(openssl rand -hex 16) AGORA_SECRET_KEY=$(openssl rand -hex 32)
docker compose up -d
# the first visit creates the owner account`}</Code>
        <p style={{ marginBottom: 0 }}>
          Agora is one program and a PostgreSQL database. Everything that changes while it runs (models, groups, budgets, web search, retention, Desktop grants) is set in these admin pages. What follows is set when the server starts, as environment variables or flags.
        </p>
      </Section>
      <Section title="Server settings">
        <Options
          head={['Variable', 'Meaning (default)']}
          rows={[
            [<code>AGORA_DATABASE_URL</code>, 'The PostgreSQL database'],
            [<code>AGORA_BIND</code>, 'Address to listen on (127.0.0.1:8790)'],
            [<code>AGORA_BASE_URL</code>, 'The address people use; single sign-on redirects are built from it'],
            [<code>AGORA_SECRET_KEY</code>, 'Encrypts provider keys and tokens in the database. Set it, keep it safe, never change it: stored keys become unreadable otherwise'],
            [<code>AGORA_SECURE_COOKIES</code>, 'Set to true behind HTTPS (false)'],
            [<code>AGORA_TRUST_PROXY</code>, 'Take people’s addresses from X-Forwarded-For, behind a reverse proxy (false)'],
            [<><code>AGORA_SESSION_DAYS</code>, <code>AGORA_SESSION_IDLE_MINUTES</code></>, 'How long a sign-in lasts (14 days), and after how long without activity it ends (never)'],
            [<><code>AGORA_AUTH_PROVIDERS</code>, <code>AGORA_AUTH_PROVIDERS_FILE</code></>, 'Single sign-on providers as JSON'],
            [<code>AGORA_DISABLE_PASSWORD_LOGIN</code>, 'Single sign-on only (false)'],
            [<code>AGORA_FETCH_ALLOW_PRIVATE</code>, 'Let models open addresses in private networks (false)'],
            [<code>AGORA_MODEL_TIMEOUT_SECS</code>, 'How long to wait for a model to start answering, and between pieces of an answer (300)'],
            [<><code>AGORA_CLAUDE_BIN</code>, <code>AGORA_CLAUDE_DIR</code></>, 'Claude Code, for models that answer through it, and the folder it runs in (claude, ./data/claude-code)'],
            [<><code>AGORA_MCP_STDIO</code>, <code>AGORA_MCP_DIR</code></>, 'Whether MCP servers may be programs the server starts (true; false: servers at a URL only), and where they run (./data/mcp)'],
            [<code>AGORA_LOG_FORMAT</code>, 'text, or json for log collectors'],
          ]}
        />
      </Section>
      <Section title="Behind a reverse proxy">
        <ul>
          <li>Set <code>AGORA_BASE_URL</code> to the public address, <code>AGORA_SECURE_COOKIES=true</code> and <code>AGORA_TRUST_PROXY=true</code>.</li>
          <li>Answers stream and the desktop app keeps a WebSocket open (<code>/api/desktop/ws</code>): the proxy must not buffer responses and must pass WebSocket upgrades, with timeouts long enough for a long answer.</li>
          <li>Messages can carry files: allow request bodies of 32 MB.</li>
        </ul>
      </Section>
      <Section title="Commands">
        <Code>{`agora serve            # the server (default)
agora migrate          # apply database changes and exit
agora verify-audit     # check the audit log's chain
agora healthcheck      # ask the running server whether it is well (for containers)`}</Code>
      </Section>
      <Section title="Backups and updates">
        <ul>
          <li><b>Back up the database and the secret key.</b> The database holds everything: accounts, chats, attached files, usage, the audit log, settings. Without the same <code>AGORA_SECRET_KEY</code>, the provider keys in a restored database can't be read.</li>
          <li>Sessions of models that answer through Claude Code are files in the server account's home folder. Losing them loses nothing visible: such a chat continues with a new session that is given the conversation.</li>
          <li><b>Updating:</b> start the new version. Database changes are applied when the server starts.</li>
          <li>With several servers behind a load balancer, a desktop app is connected to one of them, and its tools only work for answers written by that one.</li>
        </ul>
      </Section>
    </>
  )
}
