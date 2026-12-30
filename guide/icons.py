"""Small line icons for navigation and figure controls."""

PATHS = {
    "system": "M3 4h18v13H3zM8 21h8M12 17v4",
    "light": "M17 12a5 5 0 1 1-10 0 5 5 0 1 1 10 0ZM12 2v2m0 16v2M2 12h2m16 0h2M5 5l1 1m12 12 1 1M5 19l1-1M18 6l1-1",
    "dark": "M20.8 14.5A9 9 0 0 1 9.5 3.2a9 9 0 1 0 11.3 11.3Z",
    "index": "M9 3h6v5H9zM3 16h6v5H3zM15 16h6v5h-6zM12 8v4m-6 4v-4h12v4",
    "local": "M3 4h18v13H3zM8 21h8M12 17v4M7 8l3 2-3 2m6 0h3",
    "send": "M21.5 2.5 2.8 10.1 11 13l3 8.2zM11 13 21.5 2.5",
    "approval": "M12 2c3 2 6 3 8 3v6q0 7-8 11-8-4-8-11V5q4-1 8-3Zm-4 9 3 3 5-5",
    "wake": "M4 17h16l-2-4V9a6 6 0 0 0-12 0v4zM10 20q2 3 4 0M12 3V2",
    "join": "M13 14a6 6 0 1 0-3-3L2 19v3h4v-3h3v-2zM16 8h.1",
    "matrix": "M3 4h18v16H3zM12 4v16M3 9h18",
    "left": "m14.5 6-6 6 6 6", "right": "m9.5 6 6 6-6 6",
    "close": "m6 6 12 12M6 18 18 6", "menu": "M3 6h18M3 12h18M3 18h18",
    "expand": "M4 9V4h5m6 0h5v5M4 15v5h5m6 0h5v-5",
    "download": "M12 3v12m-5-5 5 5 5-5M4 16v4h16v-4",
    "flask": "M9 3h6m-5 0v7L4 20q-.4 1 1 1h14q1.4 0 1-1l-6-10V3M8 14h8",
    "lock": "M5 10h14v11H5zM8 10V7a4 4 0 0 1 8 0v3M12 14v3",
    "book": "M12 6Q7 3 2 5v14q5-2 10 1 5-3 10-1V5q-5-2-10 1v14",
    "search": "M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0Zm-2 5 6 6",
    "open": "M15 3h6v6m0-6L11 13m0-9H4v16h16v-7",
    "language": "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0ZM2 12h20M12 2q-9 10 0 20 9-10 0-20Z",
    "layers": "m12 2 10 5-10 5L2 7zM2 12l10 5 10-5M2 17l10 5 10-5",
    "play": "M6 4v16l13-8Z",
    "info": "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0ZM12 11v5m0-9v.15",
    "git": "M9 21v-3.5q0-1 .6-1.6C5 15.4 3 13 3 9q0-2 1.7-3.7Q4.2 4 5 2q2 0 4 1.4 3-.8 6 0Q17 2 19 2q.8 2 .3 3.3Q21 7 21 9q0 6-6.6 6.9.6.6.6 1.6V21M9 19q-4 1-5-1.5Q3 16 2 16",
}


def icon(name):
    return (f'<svg aria-hidden="true" class="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" '
            f'stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="{PATHS[name]}"/></svg>')
