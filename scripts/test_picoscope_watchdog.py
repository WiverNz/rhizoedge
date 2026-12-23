from pathlib import Path
import json,os,shutil,subprocess,sys,tempfile,time
# The supervisor is Windows PowerShell: it runs natively on Windows and from
# WSL. A plain Linux host (the Linux CI runner) has neither; the Windows CI job
# runs this test for real.
if os.name!='nt' and not (shutil.which('wslpath') and shutil.which('powershell.exe')):
    print('skipped: needs Windows PowerShell (Windows or WSL); the Windows CI job runs it')
    sys.exit(0)
root=Path(__file__).resolve().parent.parent
base=root/'local/evidence/picoscope'
base.mkdir(parents=True,exist_ok=True)
folder=Path(tempfile.mkdtemp(prefix='watchdog-software-test-',dir=base))
s=(root/'scripts/picoscope-windows.ps1').read_text()
pos=s.index("$result=[ordered]@{schema_version")
# Test a copy of the exact supervisor with a sleeping worker; no USB imports.
(folder/'supervisor-test.ps1').write_text(s[:pos]+"Start-Sleep -Seconds 30\n",newline='\n')
def wp(p):return str(p) if os.name=='nt' else subprocess.check_output(['wslpath','-w',str(p)],text=True).strip()
r={'result_file':wp(folder/'result.json'),'output_dir':wp(folder),'process_timeout_s':1}
(folder/'request.json').write_text(json.dumps(r))
# A cold Windows runner needs several seconds to start PowerShell and compile
# the supervisor's C# support code. The property under test is that the worker
# (which sleeps 30 s) is cut off by the supervisor's 1 s timeout, so the bound
# stays well below 30 s rather than tight around the start-up time.
start=time.monotonic()
p=subprocess.run(['powershell.exe','-NoProfile','-ExecutionPolicy','Bypass','-File',wp(folder/'supervisor-test.ps1'),'-RequestFile',wp(folder/'request.json')],capture_output=True,text=True,timeout=60)
result=json.loads(p.stdout)
assert p.returncode==21 and result['exit_code']==21 and result['worker_exited'] is True, (p.returncode,result)
assert time.monotonic()-start<25, time.monotonic()-start
print('Native supervisor: timeout -> exit 21, worker terminated; no device API called.')
