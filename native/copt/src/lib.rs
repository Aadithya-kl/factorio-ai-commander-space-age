use libloading::Library;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread::{self, JoinHandle};

const MINIMIZE: c_int = 1;
const OPTIMAL: c_int = 1;
type Raw = *mut c_void;
type Create = unsafe extern "system" fn(*mut Raw) -> c_int;
type CreateFrom = unsafe extern "system" fn(Raw, *mut Raw) -> c_int;
type Delete = unsafe extern "system" fn(*mut Raw) -> c_int;
type LoadProb = unsafe extern "system" fn(
    prob: Raw,
    columns: c_int,
    rows: c_int,
    sense: c_int,
    constant: f64,
    objective: *const f64,
    col_start: *const c_int,
    col_count: *const c_int,
    row_index: *const c_int,
    values: *const f64,
    col_type: *const c_char,
    col_lower: *const f64,
    col_upper: *const f64,
    row_sense: *const c_char,
    row_lower: *const f64,
    row_upper: *const f64,
    col_names: *const *const c_char,
    row_names: *const *const c_char,
) -> c_int;
type Answer = Result<(c_int, Vec<f64>), String>;

struct Api {
    error_message: unsafe extern "system" fn(c_int, *mut c_char, c_int) -> c_int,
    create_config: Create,
    set_config: unsafe extern "system" fn(Raw, *const c_char, *const c_char) -> c_int,
    delete_config: Delete,
    create_env: CreateFrom,
    delete_env: Delete,
    create_prob: CreateFrom,
    delete_prob: Delete,
    load_prob: LoadProb,
    set_int_param: unsafe extern "system" fn(Raw, *const c_char, c_int) -> c_int,
    solve: unsafe extern "system" fn(Raw) -> c_int,
    get_int_attr: unsafe extern "system" fn(Raw, *const c_char, *mut c_int) -> c_int,
    get_lp_solution:
        unsafe extern "system" fn(Raw, *mut f64, *mut f64, *mut f64, *mut f64) -> c_int,
    _library: Library,
}

impl Api {
    fn load(path: &Path) -> Result<Self, String> {
        if !path.is_absolute() {
            return Err("COPT library path must be absolute".into());
        }
        // The path points to the user-installed COPT SDK. All symbols use the COPT 8 C ABI.
        let library = unsafe {
            #[cfg(windows)]
            {
                use libloading::os::windows::{
                    Library as WindowsLibrary, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
                    LOAD_LIBRARY_SEARCH_SYSTEM32,
                };
                WindowsLibrary::load_with_flags(
                    path,
                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
                .map(Library::from)
            }
            #[cfg(not(windows))]
            {
                Library::new(path)
            }
        }
        .map_err(|err| err.to_string())?;

        unsafe {
            let banner: unsafe extern "system" fn(*mut c_char, c_int) -> c_int =
                symbol(&library, b"COPT_GetBanner\0")?;
            let mut text = [0u8; 512];
            if banner(text.as_mut_ptr().cast(), text.len() as c_int) != 0
                || !message(&text).contains("Cardinal Optimizer v8.")
            {
                return Err("Rust solver requires a COPT 8 SDK library".into());
            }
            Ok(Self {
                error_message: symbol(&library, b"COPT_GetRetcodeMsg\0")?,
                create_config: symbol(&library, b"COPT_CreateEnvConfig\0")?,
                set_config: symbol(&library, b"COPT_SetEnvConfig\0")?,
                delete_config: symbol(&library, b"COPT_DeleteEnvConfig\0")?,
                create_env: symbol(&library, b"COPT_CreateEnvWithConfig\0")?,
                delete_env: symbol(&library, b"COPT_DeleteEnv\0")?,
                create_prob: symbol(&library, b"COPT_CreateProb\0")?,
                delete_prob: symbol(&library, b"COPT_DeleteProb\0")?,
                load_prob: symbol(&library, b"COPT_LoadProb\0")?,
                set_int_param: symbol(&library, b"COPT_SetIntParam\0")?,
                solve: symbol(&library, b"COPT_Solve\0")?,
                get_int_attr: symbol(&library, b"COPT_GetIntAttr\0")?,
                get_lp_solution: symbol(&library, b"COPT_GetLpSolution\0")?,
                _library: library,
            })
        }
    }

    fn check(&self, code: c_int, call: &str) -> Result<(), String> {
        if code == 0 {
            return Ok(());
        }
        let mut text = [0u8; 512];
        unsafe { (self.error_message)(code, text.as_mut_ptr().cast(), text.len() as c_int) };
        Err(format!("{call} ({code}): {}", message(&text)))
    }

    fn environment(&self) -> Result<Handle<'_>, String> {
        let mut config = Handle::new(self, self.delete_config);
        let code = unsafe { (self.create_config)(&mut config.raw) };
        config.created(code, "COPT_CreateEnvConfig")?;
        self.check(
            unsafe { (self.set_config)(config.raw, c"nobanner".as_ptr(), c"1".as_ptr()) },
            "COPT_SetEnvConfig",
        )?;
        let mut env = Handle::new(self, self.delete_env);
        let code = unsafe { (self.create_env)(config.raw, &mut env.raw) };
        env.created(code, "COPT_CreateEnvWithConfig")?;
        Ok(env)
    }

    fn solve_lp(&self, env: &Handle<'_>, lp: &Lp) -> Answer {
        let mut prob = Handle::new(self, self.delete_prob);
        let code = unsafe { (self.create_prob)(env.raw, &mut prob.raw) };
        prob.created(code, "COPT_CreateProb")?;
        // Load continuous nonnegative variables and use the demand for both row bounds.
        self.check(
            unsafe {
                (self.load_prob)(
                    prob.raw,
                    lp.objective.len() as c_int,
                    lp.demand.len() as c_int,
                    MINIMIZE,
                    0.0,
                    lp.objective.as_ptr(),
                    lp.col_start.as_ptr(),
                    ptr::null(),
                    lp.row_index.as_ptr(),
                    lp.values.as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    lp.demand.as_ptr(),
                    lp.demand.as_ptr(),
                    ptr::null(),
                    ptr::null(),
                )
            },
            "COPT_LoadProb",
        )?;
        for (name, value) in [(c"Logging", 0), (c"Threads", 1)] {
            self.check(
                unsafe { (self.set_int_param)(prob.raw, name.as_ptr(), value) },
                "COPT_SetIntParam",
            )?;
        }
        self.check(unsafe { (self.solve)(prob.raw) }, "COPT_Solve")?;

        let mut status = 0;
        self.check(
            unsafe { (self.get_int_attr)(prob.raw, c"LpStatus".as_ptr(), &mut status) },
            "COPT_GetIntAttr",
        )?;
        if status != OPTIMAL {
            return Ok((status, Vec::new()));
        }
        let mut x = vec![0.0; lp.objective.len()];
        self.check(
            unsafe {
                (self.get_lp_solution)(
                    prob.raw,
                    x.as_mut_ptr(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            },
            "COPT_GetLpSolution",
        )?;
        Ok((status, x))
    }
}

unsafe fn symbol<T: Copy>(library: &Library, name: &[u8]) -> Result<T, String> {
    unsafe { library.get::<T>(name) }
        .map(|symbol| *symbol)
        .map_err(|err| err.to_string())
}

fn message(buffer: &[u8]) -> String {
    CStr::from_bytes_until_nul(buffer)
        .map(|text| text.to_string_lossy().into_owned())
        .unwrap_or_default()
}

struct Handle<'a> {
    api: &'a Api,
    raw: Raw,
    delete: Delete,
}

impl<'a> Handle<'a> {
    fn new(api: &'a Api, delete: Delete) -> Self {
        Self {
            api,
            raw: ptr::null_mut(),
            delete,
        }
    }

    fn created(&self, code: c_int, call: &str) -> Result<(), String> {
        self.api.check(code, call)?;
        if self.raw.is_null() {
            return Err(format!("{call} returned an empty handle"));
        }
        Ok(())
    }
}

impl Drop for Handle<'_> {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { (self.delete)(&mut self.raw) };
        }
    }
}

struct Lp {
    objective: Vec<f64>,
    demand: Vec<f64>,
    col_start: Vec<c_int>,
    row_index: Vec<c_int>,
    values: Vec<f64>,
}

impl Lp {
    fn from_columns<I>(
        objective: Vec<f64>,
        demand: Vec<f64>,
        columns: impl ExactSizeIterator<Item = I>,
    ) -> Result<Self, String>
    where
        I: IntoIterator<Item = (usize, f64)>,
    {
        if objective.is_empty()
            || objective.len() != columns.len()
            || demand.is_empty()
            || objective.len() > c_int::MAX as usize
            || demand.len() > c_int::MAX as usize
        {
            return Err("Invalid LP dimensions".into());
        }
        if objective
            .iter()
            .chain(&demand)
            .any(|value| !value.is_finite())
        {
            return Err("LP objective and demand must be finite".into());
        }

        let mut col_start = Vec::with_capacity(columns.len() + 1);
        let mut row_index = Vec::new();
        let mut values = Vec::new();
        col_start.push(0);
        for column in columns {
            for (row, value) in column {
                if row >= demand.len() || !value.is_finite() {
                    return Err("Invalid LP coefficient".into());
                }
                if value != 0.0 {
                    row_index.push(row as c_int);
                    values.push(value);
                }
            }
            col_start.push(c_int::try_from(values.len()).map_err(|_| "Too many LP coefficients")?);
        }
        Ok(Self {
            objective,
            demand,
            col_start,
            row_index,
            values,
        })
    }

}

struct Job {
    lp: Lp,
    reply: SyncSender<Answer>,
}

fn run(api: Api, incoming: Receiver<Job>) {
    // COPT objects are created, used and dropped by this worker thread.
    let mut env = None;
    for job in incoming {
        let answer = (|| {
            if env.is_none() {
                env = Some(api.environment()?);
            }
            api.solve_lp(env.as_ref().expect("COPT environment initialized"), &job.lp)
        })();
        if answer.is_err() {
            env = None;
        }
        let _ = job.reply.send(answer);
    }
}

pub struct Solver {
    jobs: Option<Sender<Job>>,
    worker: Option<JoinHandle<()>>,
}

impl Solver {
    pub fn installed() -> Result<Self, String> {
        let library = match std::env::consts::OS {
            "windows" => "bin/copt.dll",
            "darwin" => "lib/libcopt.dylib",
            "linux" => "lib/libcopt.so",
            os => return Err(format!("COPT SDK discovery is unavailable on {os}")),
        };
        let home = std::env::var_os("COPT_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                #[cfg(windows)]
                return std::env::var_os("ProgramFiles")
                    .map(|dir| PathBuf::from(dir).join("copt80"));
                #[cfg(not(windows))]
                return None;
            })
            .ok_or("请将 COPT_HOME 指向 COPT 8 SDK")?;
        let path = home.join(library);
        let path = path
            .canonicalize()
            .map_err(|err| format!("COPT SDK {}: {err}", path.display()))?;
        Self::new(path)
    }

    pub fn new(path: PathBuf) -> Result<Self, String> {
        let api = Api::load(&path)?;
        let (jobs, incoming) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("copt".into())
            .spawn(move || run(api, incoming))
            .map_err(|err| err.to_string())?;
        Ok(Self {
            jobs: Some(jobs),
            worker: Some(worker),
        })
    }

    pub fn solve_eq(
        &self,
        objective: &[f64],
        columns: &[Vec<(usize, f64)>],
        demand: &[f64],
    ) -> Result<Vec<f64>, String> {
        let lp = Lp::from_columns(
            objective.to_vec(),
            demand.to_vec(),
            columns.iter().map(|column| column.iter().copied()),
        )?;
        let (status, values) = self.submit(lp)?;
        match status {
            OPTIMAL => Ok(values),
            2 => Err("约束不可行".into()),
            3 => Err("目标无界".into()),
            4 => Err("约束不可行或目标无界".into()),
            code => Err(format!("状态码 {code}")),
        }
    }

    fn submit(&self, lp: Lp) -> Answer {
        let (reply, completed) = mpsc::sync_channel(1);
        self.jobs
            .as_ref()
            .unwrap()
            .send(Job { lp, reply })
            .map_err(|_| "COPT worker stopped")?;
        completed.recv().map_err(|_| "COPT worker stopped")?
    }
}

impl Drop for Solver {
    fn drop(&mut self) {
        drop(self.jobs.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
