// 브라우저로 들어오는 사람의 첫 화면: 로그인하고 프로젝트를 고른다.
const $ = (id) => document.getElementById(id);
const api = async (method, url, body) => {
  const res = await fetch(url, method === 'GET' ? undefined : { method, headers: { 'content-type': 'application/json' }, body: JSON.stringify(body ?? {}) });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw Object.assign(new Error(data.error ?? '요청을 처리하지 못했습니다'), { status: res.status });
  return data;
};
// 로그인 뒤에 돌아갈 주소. 이 서버 안의 주소만 받는다.
const next = (() => {
  const value = new URLSearchParams(location.search).get('next') ?? '';
  return value.startsWith('/p/') && !value.includes('\\') && !value.startsWith('//') ? value : null;
})();

const showHome = (me) => {
  $('login').hidden = true;
  $('home').hidden = false;
  $('who').textContent = `${me.user.name} (${me.user.email})`;
  const list = $('projects');
  list.replaceChildren(
    ...me.projects
      .filter((p) => !p.archived)
      .map((p) => {
        const a = document.createElement('a');
        a.href = `/p/${encodeURIComponent(p.slug)}/`;
        const name = document.createElement('strong');
        name.textContent = p.name;
        const role = document.createElement('span');
        role.className = 'role';
        role.textContent = p.roleName;
        const desc = document.createElement('span');
        desc.className = 'desc';
        desc.textContent = p.description;
        a.append(name, role, desc);
        const li = document.createElement('li');
        li.append(a);
        return li;
      }),
  );
  $('empty').hidden = list.children.length > 0;
};

const start = async () => {
  try {
    const me = await api('GET', '/api/me');
    if (next) return location.replace(next);
    showHome(me);
  } catch (err) {
    if (err.status !== 401) $('error').textContent = err.message;
    $('error').hidden = err.status === 401;
    $('login').hidden = false;
    $('email').focus();
  }
};

$('login').addEventListener('submit', async (e) => {
  e.preventDefault();
  $('error').hidden = true;
  try {
    await api('POST', '/api/auth/login', { email: $('email').value, password: $('password').value, client: 'web' });
    $('password').value = '';
    await start();
  } catch (err) {
    $('error').textContent = err.message;
    $('error').hidden = false;
  }
});
$('logout').addEventListener('click', async () => {
  await api('POST', '/api/auth/logout').catch(() => {});
  location.replace('/');
});

start();
