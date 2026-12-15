"""python3 tests/voice.py sample.pcm (16 kHz mono S16LE, requires websockets>=15)"""
import asyncio, json, os, sys, time, websockets
from pathlib import Path

async def main():
    origin = os.getenv('PUBLIC_ORIGIN','http://localhost:8787')
    audio = Path(sys.argv[1]).read_bytes()
    route = '/call' if sys.argv[2:]==['live'] else '/call/standard'
    async with websockets.connect('ws'+origin[4:]+route,origin=origin) as ws:
        await ws.send(os.environ['CALL_TOKEN'])
        status = await ws.recv()
        assert status=='ready', status
        start = time.monotonic()
        async def feed():
            for i in range(0,len(audio)+320000,640):
                await ws.send(audio[i:i+640].ljust(640,b'\0'))
                await asyncio.sleep(max(0,start+(i+640)/32000-time.monotonic()))
        task = asyncio.create_task(feed())
        pending = False
        received = 0
        async for msg in ws:
            if isinstance(msg,bytes):
                if not received:
                    print('first PCM after sample (ms)',round((time.monotonic()-start-len(audio)/32000)*1000))
                received += len(msg)
            elif msg=='end' and not pending and received:
                break
            elif msg.startswith('{'):
                event = json.loads(msg)
                if event['kind']=='task':
                    pending = True
                elif event['kind']=='finished':
                    pending = False
                    received = 0
                print(event.get('text',event),end='',flush=True)
            else:
                print(msg)
        task.cancel()
        print('\noutput bytes',received)
        assert received
asyncio.run(asyncio.wait_for(main(),50))
