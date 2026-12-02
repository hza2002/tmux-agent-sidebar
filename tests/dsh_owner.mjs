// Isolated-tmux fixture. Execute only inside the private server created by Rust.
import { execFileSync, spawnSync } from 'node:child_process';
import { readFileSync, writeFileSync, existsSync } from 'node:fs';
const [binary, channel] = process.argv.slice(2);
const base = {version:1,instance:`test-${process.pid}`,pid:process.pid,
  process_start:execFileSync('ps',['-p',String(process.pid),'-o','lstart='],{encoding:'utf8',env:{...process.env,LC_ALL:'C'}}).trim().replace(/\s+/g,' '),
  activation:1,revision:1,binding:0,session_id:null,cwd:'/tmp',title:'',status:'unknown',turn_id:null,started_at:null,completion_id:null,wait_id:null,wait_reason:null};
let report={...base}, last='';
const timer=setInterval(()=>{
  if(!existsSync(channel))return;
  const text=readFileSync(channel,'utf8');if(text===last)return;last=text;
  try {
    const command=JSON.parse(text);
    if(command.exit){clearInterval(timer);process.exit(0);}
    const payload=command.raw??{...report,...command.change,revision:report.revision+1};
    if(!command.raw)report=payload;
    const result=spawnSync(binary,['hook','dsh','snapshot'],{input:JSON.stringify(payload),encoding:'utf8'});
    writeFileSync(channel+'.result',JSON.stringify({nonce:command.nonce,code:result.status,report}));
  } catch(e){writeFileSync(channel+'.error',String(e));}
},10);
writeFileSync(channel+'.ready',JSON.stringify(base));
