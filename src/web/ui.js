// Optional browser controls. SQL, navigation and writes use the same Rust forms
// with or without this file. Only display preferences may enter tab storage.
(() => {
    'use strict';
    const find = (selector, root = document) => root.querySelector(selector);
    const all = (selector, root = document) => Array.from(root.querySelectorAll(selector));
    const page = document.body;
    const nav = find('#nav');
    const palette = find('#palette');
    const command = find('[name=command]');
    const matches = find('#matches');
    const editor = find('textarea[name=sql]');
    const grid = find('table.data');
    const mac = /Mac|iPhone|iPad/.test(navigator.platform);
    const mod = mac ? '⌘' : 'Ctrl';
    const shortcut = e => (mac ? e.metaKey : e.ctrlKey) && !e.altKey;
    const hasPopover = () => typeof palette.showPopover === 'function' && find(':popover-open');
    const visible = node => node.scrollIntoView({block: 'nearest', inline: 'nearest'});
    const feedback = find('#feedback');
    let timer;
    function announce(text) {
        clearTimeout(timer);
        feedback.textContent = text;
        timer = setTimeout(() => { feedback.textContent = ''; }, 2300);
    }
    async function copy(value, label) {
        try {
            await navigator.clipboard.writeText(value);
            announce(label + ' copied');
        } catch {
            announce('Clipboard unavailable. Select the text and copy it manually.');
        }
    }

    function preference(selector, name, apply) {
        const button = find(selector);
        if (!button) return;
        const key = 'oxigin.ui.' + name;
        let active = false;
        try { active = sessionStorage.getItem(key) === '1'; } catch { /* Optional. */ }
        apply(active, button);
        button.addEventListener('click', () => {
            active = !active;
            apply(active, button);
            try { sessionStorage.setItem(key, active ? '1' : '0'); } catch { /* Optional. */ }
        });
    }
    preference('.sidebar-button', 'narrow', (on, button) => {
        page.classList.toggle('no-sidebar', on);
        button.setAttribute('aria-expanded', String(!on));
    });
    preference('.density', 'compact', (on, button) => {
        page.classList.toggle('compact', on);
        button.setAttribute('aria-pressed', String(on));
        button.title = on ? 'Comfortable rows' : 'Compact rows';
    });

    const tableSearch = find('.table-search input');
    const tables = all('.object-row').map(row => ({
        row, target: find('.object', row), name: find('.object span:nth-child(2)', row).textContent
    }));
    tableSearch?.addEventListener('input', () => {
        const query = tableSearch.value.trim().toLowerCase();
        for (const {row, name} of tables) row.hidden = !name.toLowerCase().includes(query);
        find('#no-tables').hidden = !tables.length || tables.some(t => !t.row.hidden);
    });
    tableSearch?.addEventListener('keydown', e => {
        if (e.key === 'Enter' && !e.isComposing) {
            e.preventDefault();
            tables.find(t => !t.row.hidden)?.target.click();
        }
    });

    // Match existing, authorized controls. The menu never offers write or
    // delete actions. Its read-only SQL fallback is checked again by Rust.
    const options = [];
    function add(target, label, kind, hint = '') {
        if (!target) return;
        const title = label || target.textContent.trim();
        options.push({target, title, kind, text: (title + ' ' + hint).toLowerCase()});
    }
    add(find('.tabs [value=new]'), 'New query', 'Action', 'new tab');
    if (!editor) options.push({title: 'New query', text: 'new query tab', kind: 'Action', newTab: true});
    add(find('[value=undo_close]'), 'Reopen closed tab', 'Action', 'restore');
    add(find('header .db-new'), 'New database', 'Action', 'create');
    add(find('button.connection'), 'Switch database', 'Action', 'open');
    for (const link of all('nav > a, nav > button:not([hidden])')) add(link, '', 'Page');
    for (const tab of all('.tab')) add(tab, '', 'Tab');
    for (const {target, name} of tables) add(target, name, 'Table');
    add(find('header [title="Switch theme"]'), 'Switch theme', 'Action', 'light dark');
    add(find('[popovertarget=editor-help]'), 'Keyboard shortcuts', 'Help');
    add(find('.density'), 'Toggle row density', 'Action', 'compact');
    let results = [];
    let selected = 0;
    function mark(index) {
        selected = index;
        Array.from(matches.children).forEach((el, i) => {
            el.setAttribute('aria-selected', String(i === index));
        });
        const el = matches.children[index];
        if (el) {
            command.setAttribute('aria-activedescendant', el.id);
            visible(el);
        } else {
            command.removeAttribute('aria-activedescendant');
        }
    }
    function refresh() {
        const q = command.value.trim().toLowerCase();
        const words = q.split(/\s+/);
        results = options.filter(option => words.every(w => option.text.includes(w)));
        if (q) {
            const rank = item => item.title.toLowerCase() === q ? 0 : item.text.startsWith(q) ? 1 : 2;
            results.sort((a, b) => rank(a) - rank(b));
        }
        if (/^(select|show|describe|explain)\s/.test(q)) {
            results.unshift({title: 'Run read-only statement', kind: 'SQL'});
        }
        matches.replaceChildren();
        results.slice(0, 60).forEach(({target, title, kind}, i) => {
            const item = document.createElement('button');
            item.id = 'match-' + i;
            item.type = 'button';
            item.tabIndex = -1;
            item.setAttribute('role', 'option');
            const icon = target && find('svg', target);
            if (icon) item.append(icon.cloneNode(true));
            const label = document.createElement('span');
            label.textContent = title;
            const group = document.createElement('small');
            group.textContent = kind;
            item.append(label, group);
            item.addEventListener('click', () => activate(i));
            matches.append(item);
        });
        if (!results.length) matches.textContent = 'No match. Search for a table, tab or page.';
        mark(0);
    }
    function activate(index) {
        const item = results[index];
        if (!item) return;
        if (!item.target) {
            if (item.newTab) command.value = 'new';
            find('.btn.primary', palette).click();
            return;
        }
        command.value = '';
        palette.hidePopover();
        item.target.click();
    }
    if (typeof palette.showPopover === 'function') {
        command.removeAttribute('list');
        command.setAttribute('role', 'combobox');
        command.setAttribute('aria-autocomplete', 'list');
        command.setAttribute('aria-controls', matches.id);
        command.placeholder = 'Find commands or enter read-only SQL';
        find('.command kbd').textContent = mod + ' K';
        find('.command').title = 'Quick command (' + mod + '+K)';
        palette.addEventListener('toggle', e => {
            const open = e.newState === 'open';
            command.setAttribute('aria-expanded', String(open));
            if (open) {
                refresh();
                command.focus();
            } else command.value = '';
        });
        command.addEventListener('input', refresh);
        command.addEventListener('keydown', e => {
            if (e.isComposing) return;
            const count = matches.children.length;
            if (e.key === 'Enter') {
                e.preventDefault();
                if (count) activate(selected);
            } else if (count && ['ArrowDown', 'ArrowUp'].includes(e.key)) {
                e.preventDefault();
                mark((selected + (e.key === 'ArrowDown' ? 1 : -1) + count) % count);
            }
        });
        palette.classList.add('searchable');
    }

    if (editor) {
        const form = editor.form;
        const numbers = find('.nums');
        const preview = find('.source pre');
        const position = find('.position');
        const warning = find('.draft-info');
        const stale = warning && !warning.hidden;
        const fold = find('.fold-editor');
        // Keep a folded editor out of the way while paging, inspecting or sorting.
        // Never carry that layout into a new tab or hide a failed query.
        const foldKey = 'oxigin.ui.keep-folded';
        let folded = false;
        try {
            folded = sessionStorage.getItem(foldKey) === '1';
            sessionStorage.removeItem(foldKey);
        } catch { /* Optional. */ }
        find('.play kbd').textContent = mod + ' Enter';
        find('.copy-sql').addEventListener('click', () => copy(editor.value, 'SQL'));
        const current = find('.tab.on');
        const strip = find('.tabs');
        if (current.offsetLeft + current.offsetWidth > strip.clientWidth) {
            strip.scrollLeft = current.offsetLeft + current.offsetWidth - strip.clientWidth;
        }
        fold.addEventListener('click', () => {
            const hidden = form.classList.toggle('folded');
            fold.setAttribute('aria-expanded', String(!hidden));
            fold.title = hidden ? 'Expand editor' : 'Collapse editor';
            fold.setAttribute('aria-label', fold.title);
        });
        if (folded && find('.results') && !find('.error')) fold.click();
        function syncScroll() {
            numbers.scrollTop = preview.scrollTop = editor.scrollTop;
            preview.scrollLeft = editor.scrollLeft;
        }
        function cursor() {
            const before = editor.value.slice(0, editor.selectionStart);
            position.textContent = 'Ln ' + before.split('\n').length + '   Col ' + (before.length - before.lastIndexOf('\n'));
        }
        function update() {
            const changed = editor.value !== editor.defaultValue;
            if (warning) warning.hidden = !changed && !stale;
            form.classList.toggle('changed', changed);
            const count = Math.min(10000, editor.value.split('\n').length);
            numbers.textContent = Array.from({length: count}, (_, i) => i + 1).join('\n');
            cursor();
            syncScroll();
        }
        update();
        editor.addEventListener('input', update);
        editor.addEventListener('selectionchange', cursor);
        editor.addEventListener('scroll', syncScroll);
        editor.addEventListener('keydown', e => {
            if (!shortcut(e) || e.shiftKey || e.isComposing) return;
            if (e.key === 'Enter' || e.key.toLowerCase() === 's') {
                e.preventDefault();
                if (!e.repeat) find(e.key === 'Enter' ? '.play' : '[value=draft]').click();
            }
        });
        find('#db-new form')?.addEventListener('formdata', e => {
            e.formData.set('sql', editor.value);
            e.formData.set('epoch', form.elements.epoch.value);
        });
        find('.filter input')?.addEventListener('keydown', e => {
            if (e.key === 'Enter' && !e.isComposing) {
                e.preventDefault();
                find('.filter-go').click();
            }
        });
        let leaving = false;
        window.addEventListener('beforeunload', e => {
            if (leaving || editor.value === editor.defaultValue) return;
            e.preventDefault();
            e.returnValue = true;
        });
        document.addEventListener('submit', e => {
            if (e.target === form || e.target.closest('#db-new')) {
                if (new TextEncoder().encode(editor.value).length > 128 * 1024) {
                    e.preventDefault();
                    announce('The editor limit is 128 KiB. Copy your SQL and shorten the draft first.');
                    return;
                }
                const action = e.submitter?.value || '';
                if (form.classList.contains('folded') &&
                    /^(sort|filter|auto|clear|next|back|view|inspect|dismiss|theme)(:|$)/.test(action)) {
                    try { sessionStorage.setItem(foldKey, '1'); } catch { /* Optional. */ }
                }
                leaving = true;
                setTimeout(() => { leaving = false; }, 1500);
            }
        });
        window.addEventListener('pageshow', () => { leaving = false; });
    }

    // Never submit an over-limit row just to receive an empty form back.
    // Unsubmitted values remain in the controls, never in browser storage.
    const editingForm = find('#row-values, .dh-build form');
    if (editingForm) {
        const fields = Array.from(editingForm.elements).filter(el => el.name && el.type !== 'hidden');
        const read = el => el.type === 'checkbox' ? el.checked : el.value;
        const initial = fields.map(read);
        const changed = () => fields.some((el, i) => read(el) !== initial[i]);
        let leaving = false;
        document.addEventListener('submit', e => {
            if (e.target === editingForm && editingForm.id === 'row-values') {
                const encoder = new TextEncoder();
                const bytes = fields.filter(el => /^v\d+$/.test(el.name))
                    .reduce((n, el) => n + encoder.encode(el.value.replace(/\r\n/g, '\n')).length, 0);
                if (bytes > 128 * 1024) {
                    e.preventDefault();
                    announce('The row exceeds 128 KiB. Shorten the values before continuing.');
                    return;
                }
            }
            if (e.target !== editingForm && e.target.elements.action?.value !== 'row_cancel'
                && changed() && !window.confirm('Leave this form and discard your unsaved changes?')) {
                e.preventDefault();
                return;
            }
            leaving = true;
            setTimeout(() => { leaving = false; }, 1500);
        });
        window.addEventListener('beforeunload', e => {
            if (!leaving && changed()) {
                e.preventDefault();
                e.returnValue = true;
            }
        });
        window.addEventListener('pageshow', () => { leaving = false; });
    }

    const rows = grid && Array.from(grid.tBodies[0].rows);
    let cell = rows?.[0]?.cells[1];
    if (cell) {
        const tools = find('.copy-tools');
        const hint = find('.inspect-hint');
        const value = td => td.dataset.raw ? JSON.parse(td.dataset.raw) : td.title;
        const copyCell = () => copy(value(cell), 'Value');
        const copyRow = () => {
            const values = Array.from(cell.parentElement.cells).slice(1).map(value);
            copy(values.map(v => /[\t\n\r"]/.test(v) ? '"' + v.replaceAll('"', '""') + '"' : v).join('\t'), 'Row');
        };
        function select(td) {
            if (!td || td.cellIndex < 1) return;
            cell.tabIndex = -1;
            cell.classList.remove('picked');
            cell = td;
            cell.tabIndex = 0;
            cell.classList.add('picked');
            tools.hidden = false;
            hint.hidden = true;
        }
        cell.tabIndex = 0;
        hint.textContent = 'Select a cell to copy · Click a row number to inspect';
        find('.copy-cell').addEventListener('click', copyCell);
        find('.copy-row').addEventListener('click', copyRow);
        grid.addEventListener('focusin', e => {
            if (e.target.matches('td')) select(e.target);
        });
        grid.addEventListener('click', e => {
            const td = e.target.closest('td');
            if (!td?.cellIndex || !window.getSelection().isCollapsed) return;
            select(td);
            cell.focus({preventScroll: true});
        });
        grid.addEventListener('keydown', e => {
            if (e.target !== cell || e.isComposing || e.altKey) return;
            if (shortcut(e) && e.key.toLowerCase() === 'c' && window.getSelection().isCollapsed) {
                e.preventDefault();
                return copyCell();
            }
            if (e.metaKey || e.ctrlKey || e.shiftKey) return;
            const y = cell.parentElement.sectionRowIndex;
            const x = cell.cellIndex;
            const row = rows[y];
            if (e.key === 'Enter') {
                e.preventDefault();
                return find('.row-id', row).click();
            }
            const next = {
                ArrowDown: rows[y + 1]?.cells[x],
                ArrowUp: rows[y - 1]?.cells[x],
                ArrowLeft: row.cells[x - 1],
                ArrowRight: row.cells[x + 1],
                Home: row.cells[1],
                End: row.cells[row.cells.length - 1]
            };
            if (Object.hasOwn(next, e.key)) {
                e.preventDefault();
                select(next[e.key]);
                cell.focus({preventScroll: true});
                visible(cell);
            }
        });
    }

    document.addEventListener('keydown', e => {
        if (e.defaultPrevented || e.isComposing || e.shiftKey) return;
        if (e.key === 'Escape' && nav.checked && !hasPopover()) {
            nav.checked = false;
            nav.focus();
        }
        if (!shortcut(e) || hasPopover()) return;
        if (e.key.toLowerCase() === 'k' && palette.showPopover) {
            e.preventDefault();
            nav.checked = false;
            palette.showPopover();
        } else if (e.key.toLowerCase() === 'g' && cell) {
            e.preventDefault();
            cell.focus();
            visible(cell);
        }
    });
    const inspected = find('.selected-row .row-id');
    if (inspected && !find('.error')) {
        const panel = find('.inspector');
        const scroll = inspected.closest('.scroll');
        const rect = inspected.getBoundingClientRect();
        scroll.scrollTop += rect.top - scroll.getBoundingClientRect().top - scroll.clientHeight / 2;
        if (panel && window.innerWidth <= 740) visible(panel);
    }
    page.classList.add('interactive');
})();
