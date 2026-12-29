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
        } else {
            result.value = reply.error ?? `${reply.online} / ${reply.max} players online`;
        }
        answered = true;
    };
    socket.onclose = () => {
        if (!answered) result.value = "Gateway unavailable. Reload the page to retry.";
        servers.disabled = submit.disabled = servers.length === 0;
    };
}

form.onsubmit = event => {
    event.preventDefault();
    result.value = "Checking…";
    exchange(`status ${servers.value}`);
};
exchange("list");
