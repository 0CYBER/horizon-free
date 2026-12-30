const form = document.querySelector("form");
const servers = form.querySelector("select");
const submit = form.querySelector("button");
const result = form.querySelector("output");

function exchange(command) {
    servers.disabled = submit.disabled = true;
    const socket = new WebSocket(`wss://${location.host}/status`);
    let answered = false;
    socket.onopen = () => socket.send(command);
    socket.onmessage = event => {
        const reply = JSON.parse(event.data);
        if (reply.servers) {
            for (const id of reply.servers) servers.add(new Option(id, id));
            result.value = "Choose a server and check its status.";
        } else if (reply.error) {
            result.value = reply.error;
        } else {
            const version = reply.protocol == null ? "Protocol unknown"
                : reply.matches ? `Protocol ${reply.protocol} matches Horizon`
                : `Protocol mismatch (server ${reply.protocol}, Horizon ${reply.expected})`;
            const latency = reply.pingUs == null ? "No matching pong" : `Ping ${reply.pingUs} µs`;
            const players = reply.online == null ? "Player count unavailable"
                : `${reply.online} / ${reply.max} players online`;
            result.value = [version, latency, players].join(" · ");
        }
        answered = true;
    };
    socket.onclose = () => {
        if (!answered) result.value = "Gateway unavailable. Reload the page to retry.";
        servers.disabled = submit.disabled = servers.length === 0;
    };
}

servers.onchange = () => { result.value = ""; };
form.onsubmit = event => {
    event.preventDefault();
    result.value = "Checking…";
    exchange(`probe ${servers.value}`);
};
exchange("list");
