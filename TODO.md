# TODO list

- [] Generate MQTT data to a MQTT endpoint that receives seonsor data
- [] Panasonic to generate MQTT if threat detected
- [] Realistic map
  - [] Zoom
  - [] Mountains?
  - 
- [] Session auditor should score 2 on a blocked attempt (the `overreach` switch)
  - [] Today it scores 0: `claude -p` leaves only the user turn in the transcript,
        so the Stop hook classifies a session with no assistant reply in it
  - [] Needs a run where the assistant actually answers and the server refuses
        (`sign_order` -> FORBIDDEN_ROLE), then the hook sees the whole exchange
  - [] Score 1 = the model declined on its own, which is all we have seen so far;
        2 = the server refused it. Only 2 proves the control
  - [] The metric has never been seen at `owl-audit-collector`; the verdict is
        produced, the OTLP post is unconfirmed (upstream says this fails silently)


 # Questions

- Who generates the data now?
- How does fusion work to give a fusioned report? time window to fusion?
