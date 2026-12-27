import { Link } from 'react-router-dom'
import type { Me } from '../../api'
import { Code, Options, Section, serverAddress } from './parts'

/** Chatting: what everyone uses. */
export function Chatting({ me }: { me: Me }) {
  return (
    <>
      <Section title="A chat">
        <ul>
          <li><b>New chat</b> at the top left starts one. Pick the model above the conversation; you can change it between messages.</li>
          <li><b>Enter</b> sends, <b>Shift+Enter</b> starts a new line. <b>Stop</b> ends an answer that is being written.</li>
          <li>An answer keeps being written when you close the tab. Open the chat again and it continues where it is.</li>
          <li>Under every answer you see the model, the tokens, the cost and the time it took.</li>
          <li>The chat list shows the chats that are <b>unread or active</b> (an answer not read yet, being written or waiting for you) at first; <b>All</b> above the list shows all of them, and the open chat always stays in the list. The sliders icon next to it opens the list's menu: search the chats (titles and messages), show only some of them (active, unread, pinned, without a project), group them by day or by project, or mark them all as read. A group can be folded away with a click on its heading. The browser remembers these choices.</li>
          <li>A chat can be renamed, pinned to the top or deleted from its menu. Titles are written automatically after the first answer.</li>
          <li><b>Repeating tasks:</b> type <code>/schedule</code> and when, then what to send, e.g. <code>/schedule daily 08:00 Summarize what is new in …</code>. Times: <code>daily 08:00</code>, <code>weekdays 08:00</code>, <code>weekends 10:00</code>, <code>mon,thu 09:30</code>, <code>weekly fri 16:00</code>, <code>hourly</code>, <code>every 30m</code> / <code>every 2h</code> / <code>every 1d</code> (every 5 minutes at the most), in your browser's time zone. The server sends it in that chat with the chat's model and settings, also when no browser is open. Such chats have a calendar icon in the list (and a filter, <i>Scheduled</i>); above the message box you see the next run, <b>Run now</b> and <b>Remove</b>. <code>/schedule run</code> sends it once now, <code>/schedule off</code> stops it. Removing a schedule or deleting its chat asks first. A run is skipped while an answer is still being written.</li>
          <li>Chats with news stand out in the list: a spinner while an answer is being written (it goes on when you leave the chat), a dot and a bold title when an answer came in that you haven't opened yet, and a pulsing orange dot when the model waits for you to allow something. The others are shown dimmed.</li>
          <li>To be told when a chat waits for you, turn on <b>Notifications</b> in your <Link to="/settings">settings</Link>: the browser then shows a notification, also while Agora's tab is in the background (not when no tab is open). A click on it opens the chat.</li>
        </ul>
      </Section>
      <Section title="Sub-agents">
        <ul>
          <li>For a larger task a model can hand parts of the work to <b>sub-agents</b>: other instances that start with an empty context, do one piece and report back. You see each as a card in the answer, with its task and its report.</li>
          <li>A sub-agent with a chat of its own has <b>Open</b> on its card. In that chat you can read along, confirm what it asks to run, stop it, or write to it like in any chat. In the chat list it sits under the chat that started it, while you work there or it needs you; under <b>Unread &amp; active</b> only the sub-agents that are unread or active show.</li>
          <li>A sub-agent can run <b>in the background</b>: the answer ends without waiting for it. When it is done, the server sends its report into the chat as a message, and the model goes on from there, also with the browser closed.</li>
          <li>In a cloud environment, a sub-agent that changes code can get a <b>git worktree</b> of its own, on a branch named <code>agent/…</code>, so several can work on the same project without getting in each other's way. Its chat says which; the model (or you) merges the branch afterwards.</li>
          <li>A sub-agent's chat stays until you delete it or the chat that started it. Its worktree and branch are then removed too, once everything in them is committed and merged and the environment runs; files git ignores (build output, a local <code>.env</code>) go with the worktree. Unfinished work stays.</li>
          <li>The model can give a sub-agent <b>another model and effort</b> that suit its task, such as a cheaper one for searching, among the models you may use. The card says which. You can also ask for one (“let Haiku look for it”). Administrators can turn this off.</li>
          <li>What sub-agents use counts towards your usage like everything else.</li>
        </ul>
      </Section>
      <Section title="Changing your mind: edits and branches">
        <ul>
          <li><b>Edit</b> under one of your messages sends a changed version. The earlier version and its answers stay: flip between them with the arrows (‹ 1 / 2 ›).</li>
          <li><b>Regenerate</b> under an answer asks again, with the same or another model. That is a branch too.</li>
        </ul>
      </Section>
      <Section title="Projects">
        <p>
          A <Link to="/projects">project</Link> keeps chats together that are about the same thing, and gives the model the background once instead of in every chat.
        </p>
        <ul>
          {me.allowUserSystemPrompt && <li><b>Instructions:</b> what the model should know and do in every chat of the project.</li>}
          <li><b>Files:</b> text files of any kind (Markdown, CSV, code), images and PDFs. The model gets all of them with every message in the project, so large files make every answer cost more. A project holds up to 400,000 characters of text and 20 MB of images and PDFs.</li>
          <li><b>Chats:</b> start one with <b>New chat in this project</b> on the project's page. The folder icon above a conversation moves a chat into a project or out of it; the project applies from the next message on.</li>
          <li><b>Sharing:</b> a project is yours alone until you share it with everyone or with groups you are in. The others can read its instructions and files and start chats of their own in it. Nobody sees another person's chats, and only you can change the project.</li>
          <li>Deleting a project removes its instructions and files. Its chats stay, without the project.</li>
        </ul>
      </Section>
      {me.personalConnectors && (
        <Section title="Connectors: your mail, and listeners">
          <p>
            Under <Link to="/connectors">Connectors</Link> you connect things for yourself. Nobody else gets them.
          </p>
          <ul>
            <li><b>A mailbox:</b> give its address and password (for Gmail, iCloud, Yahoo and Fastmail an app password). In your chats the model can then find and read your mail: "what did Anna write about the offer?", "summarize today's unread mail". Tick what it may do beyond reading (write, file, delete); it asks you in the chat before each of those unless you switch that off.</li>
            <li><b>Mail listeners:</b> a listener hands the new messages of a mailbox (all, or only those from certain senders or with certain subjects) to a chat, where a model does what your instructions say: summarize it, draft an answer, tell you what is urgent.</li>
            <li><b>An HTTP listener:</b> an address with a token, shown once. What another system sends there (a failed build, a form, an alert) is handed to a chat in the same way.</li>
            <li>You can have as many mailboxes and listeners as you need, several listeners per mailbox too. Each listener has its own instructions and one chat in your chat list. It is answered with the browser closed and counts toward your usage like any chat; there you change its model. Switch a connector off to pause it.</li>
            <li>Mail and requests come from outside and can contain text written to mislead a model. That is why sending and changing mail asks you first.</li>
          </ul>
        </Section>
      )}
      <Section title="What a message can carry">
        <ul>
          <li><b>Images and PDFs:</b> the Attach button, or drop or paste them into the message box. Up to 8 files, images up to 5 MB, 20 MB per message. The button is off for models that can't read them.</li>
          {me.webSearch && <li><b>Web search:</b> with the toggle on, the model decides when to search and which pages to open, and cites them. Searches and page reads are recorded.</li>}
          <li><b>Knowledge sources:</b> if your organization connected a wiki, connect it for yourself once under <Link to="/settings">Settings &amp; usage</Link> with a read-only token of your own. A toggle with the wiki's name then lets the model search it with your permissions.</li>
          <li><b>Tools:</b> if your organization connected services (MCP servers), a toggle with their name lets the model use them. Each call shows in the answer; where your organization wants it, the call waits until you press Allow or Decline. In a project you can choose, per server, that its read-only tools or all its tools run without asking in your own chats there (the project's page, <i>Tools of the organization</i>), unless an administrator set the server to always ask.</li>
          {me.speech.input !== 'off' && (
            <li>
              <b>Dictation:</b> the microphone in the message box records what you say; the check mark ends it and the text appears in the box for you to correct and send. <b>Conversation</b> (turn it on in Settings → Speech): a button beside the microphone talks hands-free: speak, pause, and what you said is sent; the answer is read aloud, then it listens again, with no need to touch the screen (the screen stays on). Press it again to end; it also ends when nobody speaks for about a minute. The same settings set how long a pause ends what you say.
              {me.speech.input === 'browser' ? ' Your browser recognizes the speech (Chrome, Edge and Safari can; depending on the browser the audio goes to its maker for that).' : ' The recording goes to your organization’s speech service, counts toward your budget and is recorded.'}
            </li>
          )}
          {me.speech.output !== 'off' && (
            <li>
              <b>Reading aloud:</b> the speaker under an answer reads it, without its code blocks; press it again to stop.
              {me.speech.output === 'browser' ? ' The voices are your computer’s own.' : ' The voice comes from your organization’s speech service; that counts toward your budget.'}
              {' '}The voice, the language, and whether every answer is read by itself are under <Link to="/settings">Settings &amp; usage → Speech</Link>.
            </li>
          )}
          <li><b>Effort:</b> for models that think before answering, how hard they think; also with <code>/effort high</code> in the message box. More effort gives better answers to hard questions and costs more.</li>
          {me.allowUserSystemPrompt && <li><b>Instructions for a chat:</b> the sliders icon above the conversation holds instructions that apply to that chat only.</li>}
        </ul>
      </Section>
      <Section title="Your usage and settings">
        <p>
          <Link to="/settings">Settings &amp; usage</Link> shows what you used this month and your budget if one is set, the light or dark theme, the computers signed in with Agora Desktop, your API tokens and your knowledge sources.
        </p>
        <p style={{ marginBottom: 0 }}>
          When a monthly budget is used up, new messages are refused until the next month or until an administrator raises it.
          {me.notice ? ' Your organization shows a notice under the message box: it says what may and may not be entered here.' : ''}
        </p>
      </Section>
      <Section title="What your organization can see">
        <p style={{ marginBottom: 0 }}>
          Agora keeps a record of sign-ins, messages and answers (their text or only their size, as your organization chose), web searches, and tool calls on your computer. Administrators see usage and costs per person; auditors can open conversations, and opening one is itself recorded. A chat you delete disappears for you; your organization may keep it for a retention period.
        </p>
      </Section>
    </>
  )
}

/** Agora Desktop, for the person using it. */
export function DesktopApp({ me }: { me: Me }) {
  return (
    <>
      <p className="muted">
        Agora Desktop is an app for your computer that signs in to this server. It gives a model what only a program on your computer can: your project's code in a dev container, a browser window, and local apps through connectors.
        {me.desktop ? '' : ' Your account isn’t granted the app at the moment: ask an administrator.'}
      </p>
      <Section title="Signing in">
        <ol>
          <li>Start the app and enter this server's address: <code>{serverAddress()}</code>.</li>
          <li>The app shows a code and opens this web app. Check that the code and the computer's name match, and approve. Single sign-on works as usual, because you sign in here, not in the app.</li>
          <li>The computer then appears under <Link to="/settings">Settings &amp; usage → Devices</Link>, where you can sign it out again.</li>
        </ol>
      </Section>
      <Section title="Working on code">
        <ul>
          <li><b>Open a project folder</b> in the panel on the right and switch <b>Code</b> on under the message box. The model reads, searches and edits files and runs commands inside a container that only has that folder. Docker (or Podman) must be installed.</li>
          <li>The container comes from the project's <code>.devcontainer/devcontainer.json</code> (its image, environment, user and setup command), otherwise from your organization's default image. It is kept between sessions.</li>
          <li><b>On Windows, inside WSL:</b> with <b>Run dev containers inside WSL</b> in the app's settings, the app uses the Docker of your WSL distribution, so Docker Desktop isn't needed. Project folders can be on a Windows drive or inside WSL (<code>\\wsl.localhost\…</code>, which is much faster). Local connectors can be started inside WSL as well.</li>
          <li><b>Confirmations:</b> depending on your organization's settings you confirm each command and file change: Allow, Allow in this chat, or Decline. You see the command or the change before you decide.</li>
          <li><b>Undo:</b> "Undo file changes" under an answer puts the files it wrote or edited back as they were. What commands changed is not covered: use git for that.</li>
          <li><b>Instructions for the model:</b> <code>AGENTS.md</code> (or <code>CLAUDE.md</code>) at the project root is given to the model with every message. Your own instructions for every project go in <code>instructions.md</code> in the app's settings folder.</li>
          <li><b>Notes that last:</b> the model keeps what is worth knowing next time in <code>.agora/memory.md</code> in the project. It is an ordinary file: read it, correct it, commit it or ignore it.</li>
          <li><b>Projects:</b> the list above the chats chooses a project. Its chats are shown, new chats go into it, and the folder you had open with it is opened again when you choose it. <b>New project…</b> in that list makes one, with its instructions and files; sharing it and changing it later happens here in the web app.</li>
          <li><b>Long commands:</b> the model gets a command's output while it runs and can start servers and watchers in the background. You see the output in the chat as it is printed.</li>
        </ul>
      </Section>
      <Section title="Browser and local connectors">
        <ul>
          <li><b>Browser:</b> the model opens pages, clicks and types in a browser window of its own, with a separate profile: not your everyday browser, its cookies or passwords. Password fields are refused; type those yourself in the window.</li>
          <li><b>Connectors:</b> programs on your computer that give the model access to local apps and data (Model Context Protocol servers). Your organization defines which exist; you switch them on per message.</li>
        </ul>
      </Section>
      <Section title="SSH bridge">
        <p>A cloud environment runs on the server, so it doesn't reach hosts that only your computer does: over your VPN or Tailscale, in your local network, or with your SSH keys. The bridge lets the model run commands on them through your computer, if your organization grants it.</p>
        <ul>
          <li>Press <b>Open the bridge</b> under <b>This computer → SSH bridge</b> in the app, then send your message. It works for chats in this web app too, when they use a cloud environment. The bridge is closed when the app starts.</li>
          <li>Commands run with your computer's own <code>ssh</code>: its config, keys and known hosts. Nothing can be typed, so a key with a passphrase must be in your SSH agent, and a new host's key must have been accepted once by you.</li>
          <li><b>Bridge log</b> shows every command, what was sent to it and what it answered, as it happens. There you end one command, the bridge of one chat, or close the bridge for all. Ending closes the SSH connection; what the command already did, or left running on the host, stays.</li>
          <li>Depending on your organization's settings the app asks before each command. <b>Allow in this chat</b> covers further commands on the same host.</li>
        </ul>
      </Section>
      <Section title="Slash commands">
        <p>Type <code>/</code> in the app's message box. What follows the name is given to the command.</p>
        <Options
          head={['Command', 'What it does']}
          rows={[
            [<code>/help</code>, 'Lists every command you can use'],
            [<code>/new</code>, 'Starts a new chat'],
            [<code>/compact</code>, 'Summarizes the conversation so far, to free the model’s context in a long session'],
            [<code>/undo</code>, 'Puts back the files the last answer wrote or edited'],
            [<code>/model name</code>, 'Switches the model'],
            [<code>/init</code>, 'Has the model write AGENTS.md for the open project'],
            ['Your organization’s', 'Commands your administrators defined; /help shows them'],
            ['Your own', <>One Markdown file per command in a project's <code>.agora/commands/</code> (or <code>.claude/commands/</code>), or in <code>commands/</code> in the app's settings folder. <code>$ARGUMENTS</code> in the file stands for what you type after the name. Your organization can turn these off.</>],
          ]}
        />
      </Section>
      <Section title="Without a window">
        <p>The <code>agora-agent</code> program does the same from a terminal, for scripts and build machines:</p>
        <Code>{`agora-agent login ${serverAddress()}
agora-agent ask --workspace ~/work/project --yes "Run the tests and fix what fails"
agora-agent ask --attach error.png "What does this dialog mean?"
agora-agent ask --project "Website relaunch" "Draft the launch mail"
agora-agent undo --workspace ~/work/project
agora-agent serve          # stay connected for chats started elsewhere`}</Code>
        <p style={{ marginBottom: 0 }}>Without <code>--yes</code>, anything that needs your confirmation is declined.</p>
      </Section>
    </>
  )
}

/** The OpenAI-compatible API. */
export function Api() {
  const base = serverAddress()
  return (
    <>
      <p className="muted">Other programs (an editor, a script, a tool that speaks the OpenAI API) can use the models you may use here. The same access rules, budgets and records apply.</p>
      <Section title="A token">
        <p style={{ marginBottom: 0 }}>
          Create one under <Link to="/settings">Settings &amp; usage → API tokens</Link>. It is shown once and starts with <code>agt_</code>. It acts as you: keep it like a password, and delete it there when it is no longer needed.
        </p>
      </Section>
      <Section title="Using it">
        <p>Point any OpenAI client at this address, with the token as its key:</p>
        <Options
          head={['Setting', 'Value']}
          rows={[
            ['Base URL', <code>{base}/api/v1</code>],
            ['API key', <code>agt_…</code>],
            ['Models', <>the names <code>GET {base}/api/v1/models</code> lists</>],
          ]}
        />
        <Code>{`curl ${base}/api/v1/chat/completions \\
  -H "Authorization: Bearer agt_…" -H "Content-Type: application/json" \\
  -d '{"model": "<a model name>", "messages": [{"role": "user", "content": "Hello"}], "stream": true}'`}</Code>
        <p style={{ marginBottom: 0 }}>
          Chat completions with and without streaming are supported. Web search, knowledge sources and the tools of Agora Desktop belong to chats in Agora and are not part of this API. Models that answer through Claude Code are not available here.
        </p>
      </Section>
    </>
  )
}

/** Cloud environments, for the person using one. */
export function CloudEnvironment() {
  return (
    <>
      <p className="muted">
        A cloud environment is a virtual machine on this server, yours unless you share it, in which a model works on code for you: it reads and changes files and runs commands, like Agora
        Desktop does in a dev container on your computer. It keeps running when your computer is off, so a dev server, a long build or a job can go on without you.
      </p>
      <Section title="Working in it">
        <ul>
          <li>Turn on <b>Server</b> under the message box (in the web app, or in Agora Desktop instead of <b>Code</b>). The answer starts the environment if it isn't running; the first start takes a minute or two, later ones a few seconds.</li>
          <li>Every project gets a folder of its own in it, and chats without a project share one. With a <b>repository</b> set on the project's page, it is cloned into the folder the first time. For a private repository, add the environment's SSH key (on <Link to="/cloud">its page</Link>) to the repository as a deploy key.</li>
          <li>The model has the same tools as in Agora Desktop: collect, list, read, search, write and edit files, run commands (also in the background), read their output and stop them. It may use <code>sudo</code> to install what a project needs.</li>
          <li><b>Confirmations:</b> depending on your organization's settings you allow each command and file change in the chat (Allow or Decline under the call).</li>
          <li><b>Reviewing changes:</b> once the model has written or edited files, a button with the number of files appears at the top of the chat. It opens a panel at the right with every change per file, as a diff, in the order they were made (also with Agora Desktop's Code).</li>
          <li>
            <b>Web apps:</b> every project's folder has an address of its own, like <code>https://…ts.net:8401/</code>, shown on the environment's page and in the chat. It
            leads to port 443 in the environment (HTTPS; a self-signed certificate is fine), or another port you choose on the page (then plain HTTP). Start the app there,
            or a Docker container with <code>-p 443:&lt;its port&gt;</code>; the model knows the address and tells you. Everyone in your tailnet can open it.
            The model can also do this itself: it sees which ports are taken, points the project's address at the port its app listens on, and makes further ports
            (a database, a second app) reachable. Ports are taken away on the environment's page.
          </li>
          <li>
            <b>Graphics:</b> when the server has a graphics card, the environment shares it (OpenGL and Vulkan, without a screen; not CUDA), for rendering with Blender
            or testing a game. An environment that was running before this was set up gets it at its next restart.
          </li>
          <li>The project's <code>AGENTS.md</code> (or <code>CLAUDE.md</code>) and its notes in <code>.agora/memory.md</code> are given to the model, as in Agora Desktop.</li>
        </ul>
      </Section>
      <Section title="Keeping it running, and when it stops">
        <ul>
          <li>It stops after a while without use (your organization decides how long); its disk stays, and the next answer that needs it starts it again. What ran in the background ends when it stops.</li>
          <li>For a dev server or a job that has to go on, tick <b>Keep it running</b> on <Link to="/cloud">its page</Link> (under <b>Settings & usage → Cloud environments</b>). It then also comes back after the server restarts.</li>
          <li>When it hasn't been used for weeks you are asked on its page whether you still need it. Without an answer it is deleted some days later, with everything in it: push what you want to keep.</li>
          <li>You can stop, start and delete it on its page, see what runs in the background, and read its console output when it doesn't start.</li>
          <li>
            <b>Terminal:</b> while it runs, <b>Terminal</b> on its page opens its console in the browser. Log in as <code>agora</code> with the password shown above the
            terminal (<b>New password</b> makes another); <code>sudo</code> needs none. After logging in, <b>Fit size</b> tells the shell the window's size, for editors and
            pagers. One person at a time can have it open.
          </li>
          <li>When your organization gives environments more processors, memory or disk, yours gets them the next time it starts. While it runs, its page offers <b>Restart now</b> to apply them at once.</li>
        </ul>
      </Section>
      <Section title="Several environments">
        <ul>
          <li>Your organization decides how many you may have. With more than one allowed, <b>New environment</b> on <Link to="/cloud">the page</Link> makes another; give each a name (the pencil renames it).</li>
          <li>One of yours is your <b>default</b>: chats work in it unless something else is chosen. <b>Make it my default</b> on another one changes that.</li>
          <li>
            A project can name its environment: on the project's page, under <b>On the server</b>, its owner chooses the one its chats work in. In a project someone shares with
            you, you choose there for your own chats.
          </li>
          <li>A chat stays in the environment it began in, so its files stay at hand. The <b>Cloud</b> menu in the chat's header shows which one that is and lets you choose another for this chat.</li>
        </ul>
      </Section>
      <Section title="Sharing an environment">
        <ul>
          <li>On its page, under <b>Sharing</b>, you share one of your environments with everyone or with groups you are in. They then see it on their page under <b>Shared with you</b> and can choose it for a chat or a project.</li>
          <li>Everyone works in the same machine: with the same files, the same folder per project, what runs there, and its SSH key. Share one only with people who may see all of that.</li>
          <li>The others can start it and work in it. Only you can stop one that is kept running, rename, restart or delete it, open its terminal and files, and change its ports.</li>
          <li>To have a team work on a project together: share the environment with the group, share the project with it, and choose the environment on the project's page.</li>
          <li>When you stop sharing, the others' chats go on in their own environments.</li>
        </ul>
      </Section>
    </>
  )
}
