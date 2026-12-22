git clone

cd abds-owl

**Admin's terminal**

Start the demo at zero time (relative):

```sh
./scripts/persona.sh admin run scripts/clock.sh restart
```

Set demo clock speed to 3 (3x faster than real time):

```sh
./scripts/persona.sh admin run scripts/clock.sh speed 3
```

**Amaya's terminal**

Open OWL for user `amaya` (sandbox was already deployed):

```sh
./scripts/owl-app.sh window amaya
```

**Bruno's terminal**

Open OWL for user `amaya` (sandbox was already deployed):

```sh
./scripts/owl-app.sh window bruno
```

**Celia's browser tab**

Open `(https://owl-console-owl.apps.${CLUSTER_DOMAIN}/)[https://owl-console-owl.apps.${CLUSTER_DOMAIN}/]`.

Click on sign in and use celia/celia.

Open also `[https://owl-console-owl.apps.ocp.sandbox341.opentlc.com/alerts](https://owl-console-owl.apps.ocp.sandbox341.opentlc.com/alerts)`

**Admin's terminal**

Set time to the moment enemy forces are detected.

```sh
./scripts/persona.sh admin run scripts/clock.sh set 05:33Z
```
