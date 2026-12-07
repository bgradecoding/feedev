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

// 방금 로그인할 때 적은 비밀번호. 처음 비밀번호를 바꾸는 칸에 미리 채운다(화면 밖에 남기지 않는다)
let typedPassword = '';
let meId = '';

// 시스템 관리자가 정해 준 처음 비밀번호(또는 다시 정해 준 비밀번호)로 로그인했다. 바꾸기 전에는 설계 검토로 보내지 않는다
const showFirstPassword = (me) => {
  meId = me.user.id;
  $('login').hidden = true;
  $('home').hidden = true;
  $('first-password').hidden = false;
  $('current-password').value = typedPassword;
  typedPassword = '';
  (($('current-password').value ? $('new-password') : $('current-password'))).focus();
};

const start = async () => {
  try {
    const me = await api('GET', '/api/me');
    if (me.mustChangePassword) return showFirstPassword(me);
    $('first-password').hidden = true;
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
    typedPassword = $('password').value;
    $('password').value = '';
    await start();
  } catch (err) {
    $('error').textContent = err.message;
    $('error').hidden = false;
  }
});
$('first-password').addEventListener('submit', async (e) => {
  e.preventDefault();
  const fail = (message) => {
    $('password-error').textContent = message;
    $('password-error').hidden = false;
  };
  $('password-error').hidden = true;
  const password = $('new-password').value;
  if (password !== $('new-password-again').value) return fail('새 비밀번호 두 칸이 서로 다릅니다. 같게 적으십시오');
  if (password === $('current-password').value) return fail('지금 비밀번호와 다른 새 비밀번호를 적으십시오');
  try {
    await api('PATCH', `/api/users/${encodeURIComponent(meId)}`, { password, currentPassword: $('current-password').value });
    for (const id of ['current-password', 'new-password', 'new-password-again']) $(id).value = '';
    await start();
  } catch (err) {
    // 그 사이 로그인이 끊겼으면(관리자가 비밀번호를 다시 정해 열린 로그인이 닫힘 등) 로그인부터 다시 한다
    if (err.status === 401) {
      $('first-password').hidden = true;
      return start();
    }
    fail(err.message);
  }
});
const logout = async () => {
  await api('POST', '/api/auth/logout').catch(() => {});
  location.replace('/');
};
$('logout').addEventListener('click', logout);
$('first-logout').addEventListener('click', logout);

start();
